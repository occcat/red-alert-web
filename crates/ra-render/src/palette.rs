//! Multi-palette, 16+ faction house-remap, and 32-level `LightConvert` ambient/tint LUT builder.
//!
//! Produces a single `256 × (palettes * house_slots * 32)` `RGBA8` GPU lookup texture so every
//! faction color remap (`16..=31`), map day/night ambient level, ion storm, weather storm, and
//! superweapon lighting shift resolves in one fragment `texelFetch`/`textureLoad`.

use crate::error::RenderError;

/// Number of lighting shade levels per palette-house pair (`0` = deep shadow, `16` = neutral, `31` = bright).
pub const SHADE_LEVEL_COUNT: u32 = 32;
/// Width of the GPU LUT texture in texels (one column per 8-bit palette index).
pub const PALETTE_ENTRIES: usize = 256;
/// First Westwood house color remap index (inclusive).
pub const HOUSE_REMAP_START: usize = 16;
/// Last Westwood house color remap index (inclusive).
pub const HOUSE_REMAP_END: usize = 31;

/// Built-in 18 authentic RA2 / YR / RoC / Mental Omega faction color presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HouseColorPreset {
    Neutral = 0,
    Gold = 1,
    Red = 2,
    Blue = 3,
    Green = 4,
    Orange = 5,
    Cyan = 6,
    Purple = 7,
    Pink = 8,
    FoehnTeal = 9,
    ChinaCrimson = 10,
    Yellow = 11,
    DarkBlue = 12,
    OliveGreen = 13,
    DesertBrown = 14,
    ArcticWhite = 15,
    StealthCharcoal = 16,
    BioLime = 17,
}

impl HouseColorPreset {
    /// All 18 built-in presets in slot index order.
    pub const ALL: [Self; 18] = [
        Self::Neutral,
        Self::Gold,
        Self::Red,
        Self::Blue,
        Self::Green,
        Self::Orange,
        Self::Cyan,
        Self::Purple,
        Self::Pink,
        Self::FoehnTeal,
        Self::ChinaCrimson,
        Self::Yellow,
        Self::DarkBlue,
        Self::OliveGreen,
        Self::DesertBrown,
        Self::ArcticWhite,
        Self::StealthCharcoal,
        Self::BioLime,
    ];

    /// Primary sRGB anchor color used to synthesize the 16-entry `16..=31` house ramp.
    #[inline]
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::Neutral => [224, 224, 224],
            Self::Gold => [255, 220, 28],
            Self::Red => [236, 28, 28],
            Self::Blue => [44, 116, 255],
            Self::Green => [44, 212, 52],
            Self::Orange => [255, 140, 24],
            Self::Cyan => [44, 224, 244],
            Self::Purple => [176, 56, 232],
            Self::Pink => [248, 112, 188],
            Self::FoehnTeal => [28, 216, 176],
            Self::ChinaCrimson => [204, 16, 44],
            Self::Yellow => [248, 244, 88],
            Self::DarkBlue => [28, 68, 184],
            Self::OliveGreen => [76, 144, 56],
            Self::DesertBrown => [172, 112, 56],
            Self::ArcticWhite => [240, 248, 255],
            Self::StealthCharcoal => [96, 102, 116],
            Self::BioLime => [156, 244, 44],
        }
    }
}

/// 256-entry base palette parsed from either 6-bit Westwood `.PAL` (`0..=63`) or 8-bit RGB/RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteData {
    /// 256 RGBA8 entries; index `0` is always transparent `[0, 0, 0, 0]`.
    pub rgba: [[u8; 4]; PALETTE_ENTRIES],
}

impl PaletteData {
    /// Parses a standard 768-byte Westwood 6-bit VGA `.PAL` (`0..=63` expanded via `(c << 2) | (c >> 4)`).
    pub fn from_westwood_6bit(bytes: &[u8]) -> Result<Self, RenderError> {
        if bytes.len() < PALETTE_ENTRIES * 3 {
            return Err(RenderError::InvalidPaletteLength {
                actual: bytes.len(),
                expected: PALETTE_ENTRIES * 3,
            });
        }
        let mut rgba = [[0u8; 4]; PALETTE_ENTRIES];
        for (i, dst) in rgba.iter_mut().enumerate() {
            let r6 = bytes[i * 3] & 0x3F;
            let g6 = bytes[i * 3 + 1] & 0x3F;
            let b6 = bytes[i * 3 + 2] & 0x3F;
            *dst = [
                (r6 << 2) | (r6 >> 4),
                (g6 << 2) | (g6 >> 4),
                (b6 << 2) | (b6 >> 4),
                if i == 0 { 0 } else { 255 },
            ];
        }
        Ok(Self { rgba })
    }

    /// Parses a 768-byte 8-bit RGB palette (`0..=255` per channel).
    pub fn from_rgb8(bytes: &[u8]) -> Result<Self, RenderError> {
        if bytes.len() < PALETTE_ENTRIES * 3 {
            return Err(RenderError::InvalidPaletteLength {
                actual: bytes.len(),
                expected: PALETTE_ENTRIES * 3,
            });
        }
        let mut rgba = [[0u8; 4]; PALETTE_ENTRIES];
        for (i, dst) in rgba.iter_mut().enumerate() {
            *dst = [
                bytes[i * 3],
                bytes[i * 3 + 1],
                bytes[i * 3 + 2],
                if i == 0 { 0 } else { 255 },
            ];
        }
        Ok(Self { rgba })
    }

    /// Parses a 1024-byte 8-bit RGBA palette (preserving custom alpha for indices `1..=255`).
    pub fn from_rgba8(bytes: &[u8]) -> Result<Self, RenderError> {
        if bytes.len() < PALETTE_ENTRIES * 4 {
            return Err(RenderError::InvalidPaletteLength {
                actual: bytes.len(),
                expected: PALETTE_ENTRIES * 4,
            });
        }
        let mut rgba = [[0u8; 4]; PALETTE_ENTRIES];
        for (i, dst) in rgba.iter_mut().enumerate() {
            let off = i * 4;
            *dst = [
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                if i == 0 { 0 } else { bytes[off + 3] },
            ];
        }
        Ok(Self { rgba })
    }

    /// Builds a deterministic synthetic RA2-like 6-bit palette with a descending `16..=31` remap ramp.
    pub fn synthetic_ra2() -> Self {
        let mut raw = [0u8; PALETTE_ENTRIES * 3];
        for i in 1..PALETTE_ENTRIES {
            if (HOUSE_REMAP_START..=HOUSE_REMAP_END).contains(&i) {
                let ramp = (63 - (i - HOUSE_REMAP_START) * 4) as u8;
                raw[i * 3] = ramp;
                raw[i * 3 + 1] = ramp / 8;
                raw[i * 3 + 2] = ramp / 8;
            } else {
                raw[i * 3] = ((i * 7 + 11) & 0x3F) as u8;
                raw[i * 3 + 1] = ((i * 13 + 5) & 0x3F) as u8;
                raw[i * 3 + 2] = ((i * 19 + 3) & 0x3F) as u8;
            }
        }
        // Raw buffer is guaranteed 768 bytes.
        let mut rgba = [[0u8; 4]; PALETTE_ENTRIES];
        for (i, dst) in rgba.iter_mut().enumerate() {
            let r6 = raw[i * 3] & 0x3F;
            let g6 = raw[i * 3 + 1] & 0x3F;
            let b6 = raw[i * 3 + 2] & 0x3F;
            *dst = [
                (r6 << 2) | (r6 >> 4),
                (g6 << 2) | (g6 >> 4),
                (b6 << 2) | (b6 >> 4),
                if i == 0 { 0 } else { 255 },
            ];
        }
        Self { rgba }
    }
}

/// Global map ambient & superweapon lighting tint matching Westwood's `LightConvertClass`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientLightingTint {
    /// Base map ambient intensity multiplier (`1.0` = daylight, `0.55` = night).
    pub ambient: f32,
    /// Per-channel RGB tint multipliers (`[r, g, b]`).
    pub tint_rgb: [f32; 3],
    /// Minimum darkness floor at shade level `0`.
    pub min_shade_scale: f32,
    /// Maximum highlight ceiling at shade level `31`.
    pub max_shade_scale: f32,
}

impl Default for AmbientLightingTint {
    fn default() -> Self {
        Self::DAYLIGHT
    }
}

impl AmbientLightingTint {
    pub const DAYLIGHT: Self = Self {
        ambient: 1.0,
        tint_rgb: [1.0, 1.0, 1.0],
        min_shade_scale: 0.25,
        max_shade_scale: 1.75,
    };
    pub const NIGHT: Self = Self {
        ambient: 0.58,
        tint_rgb: [0.64, 0.74, 1.02],
        min_shade_scale: 0.20,
        max_shade_scale: 1.50,
    };
    pub const DUSK: Self = Self {
        ambient: 0.84,
        tint_rgb: [1.14, 0.80, 0.64],
        min_shade_scale: 0.22,
        max_shade_scale: 1.65,
    };
    pub const ION_STORM: Self = Self {
        ambient: 0.78,
        tint_rgb: [0.65, 0.90, 1.28],
        min_shade_scale: 0.22,
        max_shade_scale: 1.75,
    };
    pub const WEATHER_STORM: Self = Self {
        ambient: 0.62,
        tint_rgb: [0.58, 0.68, 0.88],
        min_shade_scale: 0.20,
        max_shade_scale: 1.55,
    };
    pub const NUCLEAR_FLASH: Self = Self {
        ambient: 1.22,
        tint_rgb: [1.32, 1.24, 0.90],
        min_shade_scale: 0.40,
        max_shade_scale: 2.00,
    };
    pub const PSYCHIC_DOMINATOR: Self = Self {
        ambient: 0.85,
        tint_rgb: [1.12, 0.62, 1.24],
        min_shade_scale: 0.22,
        max_shade_scale: 1.70,
    };
    pub const CHRONOSPHERE_SHIFT: Self = Self {
        ambient: 1.02,
        tint_rgb: [0.56, 0.86, 1.36],
        min_shade_scale: 0.25,
        max_shade_scale: 1.80,
    };

    /// Computes the scalar shade multiplier for shade index `0..=31` (`16` = neutral ambient).
    #[inline]
    pub fn shade_multiplier(&self, shade: u8) -> f32 {
        let s = shade.min(31) as f32;
        let curve = if s <= 16.0 {
            self.min_shade_scale + (1.0 - self.min_shade_scale) * (s / 16.0)
        } else {
            1.0 + (self.max_shade_scale - 1.0) * ((s - 16.0) / 15.0)
        };
        curve * self.ambient
    }
}

/// Converts sRGB `[0..255]` to `(h in [0, 360), s in [0, 1], v in [0, 1])`.
fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if (max - g).abs() <= 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h, s, max)
}

/// Converts `(h in [0, 360), s in [0, 1], v in [0, 1])` back to sRGB `[0..255]`.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let h_sector = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (h_sector % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h_sector < 1.0 {
        (c, x, 0.0)
    } else if h_sector < 2.0 {
        (x, c, 0.0)
    } else if h_sector < 3.0 {
        (0.0, c, x)
    } else if h_sector < 4.0 {
        (0.0, x, c)
    } else if h_sector < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Generates Westwood's 16-entry faction remap ramp (`indices 16..=31`) using HSV/RGB luminance
/// modulation guided by the source palette's base ramp intensity.
pub fn generate_house_remap_ramp(base_palette: &PaletteData, house_rgb: [u8; 3]) -> [[u8; 4]; 16] {
    let (h, base_s, base_v) = rgb_to_hsv(house_rgb);
    let mut ramp = [[0u8; 4]; 16];
    for (step, slot) in ramp.iter_mut().enumerate() {
        let base_c = base_palette.rgba[HOUSE_REMAP_START + step];
        // Original RA2 remap ramp encodes brightness primarily in the red channel (fallback to max).
        let base_lum = base_c[0].max(base_c[1]).max(base_c[2]) as f32 / 255.0;
        let step_weight = 1.0 - (step as f32 / 16.0);
        // Blend source palette luminance with monotonic fallback so even flat palettes look crisp.
        let lum = if base_lum > 0.0 {
            base_lum
        } else {
            step_weight
        };
        // Top highlight steps (0..2) gently lift brightness and soften saturation (Westwood specular);
        // deep shadow steps (10..15) deepen value while preserving rich faction hue.
        let highlight_t = ((2.0 - step as f32).max(0.0)) * 0.10;
        let sat = (base_s * (1.0 - highlight_t)).clamp(0.0, 1.0);
        let val = (base_v * lum + highlight_t * (1.0 - base_v * 0.5)).clamp(0.0, 1.0);
        let rgb = hsv_to_rgb(h, sat, val);
        *slot = [rgb[0], rgb[1], rgb[2], base_c[3]];
    }
    ramp
}

/// Unified GPU `256 × N` `RGBA8` Palette + Faction Remap + 32-Level Lighting Lookup Table.
///
/// Row layout:
/// `row = (palette_id * house_slots + house_id) * 32 + shade_level`
#[derive(Clone, Debug)]
pub struct PaletteLightingLut {
    palettes: Vec<PaletteData>,
    remappable: Vec<bool>,
    house_colors: Vec<[u8; 3]>,
    ambient: AmbientLightingTint,
    rgba8_texels: Vec<u8>,
    dirty: bool,
}

impl PaletteLightingLut {
    /// Creates a new LUT with `house_slots` (`1..=32`) pre-populated from `HouseColorPreset`.
    pub fn new(house_slots: u32, ambient: AmbientLightingTint) -> Result<Self, RenderError> {
        if house_slots == 0 || house_slots > 32 {
            return Err(RenderError::InvalidHouseSlotCount(house_slots));
        }
        let mut house_colors = Vec::with_capacity(house_slots as usize);
        for slot in 0..(house_slots as usize) {
            let preset = HouseColorPreset::ALL[slot % HouseColorPreset::ALL.len()];
            house_colors.push(preset.rgb());
        }
        Ok(Self {
            palettes: Vec::new(),
            remappable: Vec::new(),
            house_colors,
            ambient,
            rgba8_texels: Vec::new(),
            dirty: true,
        })
    }

    /// Creates a default LUT with 18 authentic faction slots (`HouseColorPreset::ALL`).
    pub fn with_default_factions(ambient: AmbientLightingTint) -> Self {
        Self {
            palettes: Vec::new(),
            remappable: Vec::new(),
            house_colors: HouseColorPreset::ALL.iter().map(|p| p.rgb()).collect(),
            ambient,
            rgba8_texels: Vec::new(),
            dirty: true,
        }
    }

    /// Registers a faction-remappable base palette (`16..=31` remapped per house) and appends its
    /// `house_slots × 32` LUT rows, returning `palette_id`.
    pub fn add_palette(&mut self, palette: PaletteData) -> u8 {
        let id = self.palettes.len().min(255) as u8;
        self.palettes.push(palette);
        self.remappable.push(true);
        self.rebuild_texels();
        id
    }

    /// Registers a non-remappable palette (e.g. `isotem.pal` terrain, `anim.pal` FX, or
    /// `Remapable=no` civilian structures) preserving original `16..=31` colors across all houses.
    pub fn add_unremapped_palette(&mut self, palette: PaletteData) -> u8 {
        let id = self.palettes.len().min(255) as u8;
        self.palettes.push(palette);
        self.remappable.push(false);
        self.rebuild_texels();
        id
    }

    /// Overrides the RGB color of a faction house slot (`0..house_slots`) and rebuilds the LUT.
    pub fn set_house_color(&mut self, house_id: u8, rgb: [u8; 3]) {
        if let Some(slot) = self.house_colors.get_mut(house_id as usize) {
            *slot = rgb;
            self.rebuild_texels();
        }
    }

    /// Updates global `LightConvert` ambient & tint multipliers (e.g. nightfall, ion storm, nuke).
    pub fn set_ambient(&mut self, ambient: AmbientLightingTint) {
        self.ambient = ambient;
        self.rebuild_texels();
    }

    #[inline]
    pub fn ambient(&self) -> AmbientLightingTint {
        self.ambient
    }

    #[inline]
    pub fn palette_count(&self) -> usize {
        self.palettes.len()
    }

    #[inline]
    pub fn house_slots(&self) -> u32 {
        self.house_colors.len() as u32
    }

    #[inline]
    pub fn texture_width(&self) -> u32 {
        PALETTE_ENTRIES as u32
    }

    #[inline]
    pub fn texture_height(&self) -> u32 {
        (self.palettes.len() as u32) * self.house_slots() * SHADE_LEVEL_COUNT
    }

    #[inline]
    pub fn row_index(&self, palette_id: u8, house_id: u8, shade_level: u8) -> u32 {
        if self.palettes.is_empty() || self.house_colors.is_empty() {
            return 0;
        }
        let p = (palette_id as u32).min(self.palettes.len() as u32 - 1);
        let h = (house_id as u32).min(self.house_colors.len() as u32 - 1);
        let s = (shade_level as u32).min(SHADE_LEVEL_COUNT - 1);
        (p * self.house_slots() + h) * SHADE_LEVEL_COUNT + s
    }

    /// Returns the packed `RGBA8` texture bytes (`256 × texture_height() × 4`).
    #[inline]
    pub fn rgba8_bytes(&self) -> &[u8] {
        &self.rgba8_texels
    }

    /// Returns the `256 × 4 = 1024`-byte pre-shaded `RGBA8` LUT row for
    /// `(palette_id, house_id, shade_level)` so software scanline blitters can index directly.
    #[inline]
    pub fn row_rgba8(&self, palette_id: u8, house_id: u8, shade_level: u8) -> Option<&[u8]> {
        if self.rgba8_texels.is_empty() {
            return None;
        }
        let row = self.row_index(palette_id, house_id, shade_level) as usize;
        let start = row.checked_mul(PALETTE_ENTRIES * 4)?;
        let end = start.checked_add(PALETTE_ENTRIES * 4)?;
        self.rgba8_texels.get(start..end)
    }

    /// Returns `true` if the LUT changed since the last `clear_dirty()` upload acknowledgement.
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[inline]
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Samples a single resolved `RGBA8` color identically to GPU `textureLoad(palette_lut, ...)`.
    #[inline]
    pub fn sample(&self, palette_id: u8, house_id: u8, shade_level: u8, color_idx: u8) -> [u8; 4] {
        if color_idx == 0 || self.rgba8_texels.is_empty() {
            return [0, 0, 0, 0];
        }
        let row = self.row_index(palette_id, house_id, shade_level) as usize;
        let off = (row * PALETTE_ENTRIES + color_idx as usize) * 4;
        if off + 4 > self.rgba8_texels.len() {
            return [0, 0, 0, 0];
        }
        [
            self.rgba8_texels[off],
            self.rgba8_texels[off + 1],
            self.rgba8_texels[off + 2],
            self.rgba8_texels[off + 3],
        ]
    }

    fn rebuild_texels(&mut self) {
        let total_rows = self.texture_height() as usize;
        self.rgba8_texels
            .resize(total_rows * PALETTE_ENTRIES * 4, 0);

        let tint = self.ambient.tint_rgb;
        let shade_scales: [f32; 32] =
            core::array::from_fn(|s| self.ambient.shade_multiplier(s as u8));

        for (p_idx, pal) in self.palettes.iter().enumerate() {
            let apply_remap = self.remappable.get(p_idx).copied().unwrap_or(true);
            for (h_idx, &house_rgb) in self.house_colors.iter().enumerate() {
                let mut remapped = pal.rgba;
                if apply_remap {
                    let ramp = generate_house_remap_ramp(pal, house_rgb);
                    remapped[HOUSE_REMAP_START..=HOUSE_REMAP_END].copy_from_slice(&ramp);
                }

                let base_row =
                    (p_idx * self.house_colors.len() + h_idx) * (SHADE_LEVEL_COUNT as usize);
                for (shade, &scale) in shade_scales.iter().enumerate() {
                    let row_off = (base_row + shade) * PALETTE_ENTRIES * 4;
                    let mr = scale * tint[0];
                    let mg = scale * tint[1];
                    let mb = scale * tint[2];

                    // Index 0 is always fully transparent.
                    self.rgba8_texels[row_off..row_off + 4].copy_from_slice(&[0, 0, 0, 0]);
                    for (idx, c) in remapped.iter().enumerate().skip(1) {
                        let off = row_off + idx * 4;
                        self.rgba8_texels[off] =
                            ((c[0] as f32) * mr).round().clamp(0.0, 255.0) as u8;
                        self.rgba8_texels[off + 1] =
                            ((c[1] as f32) * mg).round().clamp(0.0, 255.0) as u8;
                        self.rgba8_texels[off + 2] =
                            ((c[2] as f32) * mb).round().clamp(0.0, 255.0) as u8;
                        self.rgba8_texels[off + 3] = c[3];
                    }
                }
            }
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_6bit_expansion_and_house_remaps() {
        let mut raw = [0u8; 768];
        raw[3] = 63;
        raw[4] = 32;
        raw[5] = 0;
        for step in 0..16 {
            let idx = 16 + step;
            raw[idx * 3] = (63 - step * 4) as u8;
        }
        let Ok(pal) = PaletteData::from_westwood_6bit(&raw) else {
            panic!("6-bit palette parse failed");
        };
        assert_eq!(pal.rgba[0], [0, 0, 0, 0]);
        assert_eq!(pal.rgba[1], [255, 130, 0, 255]);

        let mut lut = PaletteLightingLut::with_default_factions(AmbientLightingTint::DAYLIGHT);
        assert!(lut.house_slots() >= 16);
        let pal_id = lut.add_palette(pal);
        assert_eq!(pal_id, 0);
        assert_eq!(lut.texture_width(), 256);
        assert_eq!(lut.texture_height(), 18 * 32);

        // Verify distinct faction remaps on index 16 at neutral shade 16.
        let red = lut.sample(0, HouseColorPreset::Red as u8, 16, 16);
        let blue = lut.sample(0, HouseColorPreset::Blue as u8, 16, 16);
        let foehn = lut.sample(0, HouseColorPreset::FoehnTeal as u8, 16, 16);
        let china = lut.sample(0, HouseColorPreset::ChinaCrimson as u8, 16, 16);
        assert!(red[0] > 200 && red[2] < 100);
        assert!(blue[2] > 200 && blue[0] < 120);
        assert!(foehn[1] > 180 && foehn[2] > 150);
        assert!(china[0] > 170 && china[1] < 90);

        // Monotonic darkening across the 16..=31 ramp.
        let bright = lut.sample(0, HouseColorPreset::Gold as u8, 16, 16);
        let dark = lut.sample(0, HouseColorPreset::Gold as u8, 16, 31);
        assert!(bright[0] > dark[0]);

        // Ambient shading: shade 0 darker than shade 16, shade 31 brighter.
        let s0 = lut.sample(0, HouseColorPreset::Neutral as u8, 0, 1);
        let s16 = lut.sample(0, HouseColorPreset::Neutral as u8, 16, 1);
        let s31 = lut.sample(0, HouseColorPreset::Neutral as u8, 31, 1);
        assert!(s0[1] < s16[1]);
        assert!(s31[1] > s16[1]);

        // Ion storm boosts blue over red.
        lut.set_ambient(AmbientLightingTint::ION_STORM);
        let ion = lut.sample(0, HouseColorPreset::Neutral as u8, 16, 16);
        assert!(ion[2] > ion[0]);
    }

    #[test]
    fn unremapped_palette_preserves_indices_16_to_31_across_houses() {
        let mut raw = [0u8; 768];
        // Populate indices 16..=31 with distinct grass greens (not faction ramp!)
        for idx in HOUSE_REMAP_START..=HOUSE_REMAP_END {
            raw[idx * 3] = 12;
            raw[idx * 3 + 1] = 48;
            raw[idx * 3 + 2] = 10;
        }
        let Ok(iso_pal) = PaletteData::from_westwood_6bit(&raw) else {
            panic!("iso palette parse failed");
        };
        let expected_green = iso_pal.rgba[16];

        let mut lut = PaletteLightingLut::with_default_factions(AmbientLightingTint::DAYLIGHT);
        let remapped_id = lut.add_palette(iso_pal.clone());
        let unremapped_id = lut.add_unremapped_palette(iso_pal);

        // Remapped palette turns index 16 blue for Blue house & gray for Neutral house.
        let remapped_blue = lut.sample(remapped_id, HouseColorPreset::Blue as u8, 16, 16);
        assert!(remapped_blue[2] > remapped_blue[1]);

        // Unremapped palette preserves exact terrain green for Neutral, Red, and Blue houses!
        for preset in [
            HouseColorPreset::Neutral,
            HouseColorPreset::Red,
            HouseColorPreset::Blue,
        ] {
            let sampled = lut.sample(unremapped_id, preset as u8, 16, 16);
            assert_eq!(sampled, expected_green);
        }

        // Verify `row_rgba8` matches `sample` bit-for-bit across all 256 entries.
        let Some(row) = lut.row_rgba8(remapped_id, HouseColorPreset::Blue as u8, 16) else {
            panic!("row_rgba8 returned None for valid palette");
        };
        assert_eq!(row.len(), PALETTE_ENTRIES * 4);
        assert_eq!(&row[0..4], &[0, 0, 0, 0]);
        for idx in 1..=255u8 {
            let off = (idx as usize) * 4;
            assert_eq!(
                &row[off..off + 4],
                &lut.sample(remapped_id, HouseColorPreset::Blue as u8, 16, idx)
            );
        }
    }
}
