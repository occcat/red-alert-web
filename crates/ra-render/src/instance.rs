//! Exact 16-byte GPU `SpriteInstance` layout and shared effect flag bitmask contract.
//!
//! Every visible terrain tile, SHP sprite, pre-baked VXL hull, shadow silhouette, FX particle,
//! and HUD selection/HP quad is encoded into a single 16-byte `Pod` struct so 20,000 visible
//! instances occupy only `320 KiB` per frame (fitting cleanly inside L2 cache).

use bytemuck::{Pod, Zeroable};

/// Maximum sprite width/height representable in the 10-bit `wh_layer` fields.
pub const MAX_INSTANCE_DIM: u16 = 0x3FF;
/// Maximum `Texture2DArray` layer index representable in the 12-bit `wh_layer` field.
pub const MAX_ATLAS_LAYER: u16 = 0xFFF;
/// Maximum house color slot index (`0..=31`).
pub const MAX_HOUSE_ID: u8 = 0x1F;
/// Maximum ambient lighting shade level (`0..=31`, `16` = neutral 1.0x).
pub const MAX_SHADE_LEVEL: u8 = 0x1F;
/// Neutral lighting shade level (`1.0x` multiplier).
pub const NEUTRAL_SHADE_LEVEL: u8 = 16;

/// Shared 14-bit sprite effect flags packed into bits `18..=31` of `pal_house_shade_flags`.
///
/// Bit positions are mirrored verbatim by `PALETTED_INSTANCED_WGSL`,
/// `PALETTED_INSTANCED_GLSL_ES300`, and `HeadlessSoftwareRenderer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SpriteFlags(u16);

impl SpriteFlags {
    /// No special rendering effects (standard opaque paletted sprite).
    pub const NONE: Self = Self(0);
    /// Bit 0: Authentic RA2 50% multiplicative ground shadow darkening.
    pub const SHADOW_50: Self = Self(1 << 0);
    /// Bit 1: Mirage/Gap/Stealth translucent cloak shimmer.
    pub const STEALTH_ALPHA: Self = Self(1 << 1);
    /// Bit 2: Chronoshift cyan-blue phase tint.
    pub const CHRONOSHIFT: Self = Self(1 << 2);
    /// Bit 3: Iron Curtain / Force Shield crimson-black metallic sheen.
    pub const IRON_CURTAIN: Self = Self(1 << 3);
    /// Bit 4: Yuri Psychic Mind-Control violet-magenta pulse.
    pub const PSYCHIC_PULSE: Self = Self(1 << 4);
    /// Bit 5: Ares/Phobos/MO energy shield rim highlight.
    pub const SHIELD_RIM: Self = Self(1 << 5);
    /// Bit 6: HUD selection bracket / health bar (fullbright UI legibility).
    pub const SELECTION_HUD: Self = Self(1 << 6);
    /// Bit 7: Horizontal mirror (`u` flipped across sprite width).
    pub const FLIP_X: Self = Self(1 << 7);
    /// Bit 8: Additive blend for lasers, beams, plasma, and explosions.
    pub const ADDITIVE_FX: Self = Self(1 << 8);
    /// Bit 9: Shroud / fog-of-war edge transition tint.
    pub const SHROUD_EDGE: Self = Self(1 << 9);
    /// Bit 10: Solid flat-color quad bypassing atlas sample (`atlas_uv[0] & 0xFF` = palette index).
    pub const SOLID_FILL: Self = Self(1 << 10);
    /// Mask covering all 14 storable flag bits (`0x3FFF`).
    pub const BIT_MASK: u16 = 0x3FFF;

    #[inline]
    pub const fn from_bits_truncate(bits: u16) -> Self {
        Self(bits & Self::BIT_MASK)
    }

    #[inline]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::BIT_MASK)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Compact 16-byte GPU sprite instance record (`#[repr(C)]`, `Pod`, `Zeroable`).
///
/// Bitfield layout:
/// - `screen_xy`: camera-relative top-left screen coordinates `(x, y)` in pixels (`±32767`).
/// - `atlas_uv`: top-left texel origin `(u, v)` in the `R8Uint` `Texture2DArray` page.
/// - `wh_layer`: `width (10b) | height (10b) << 10 | array_layer (12b) << 20`.
/// - `pal_house_shade_flags`: `palette_id (8b) | house_id (5b) << 8 | shade_level (5b) << 13 | flags (14b) << 18`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SpriteInstance {
    pub screen_xy: [i16; 2],
    pub atlas_uv: [u16; 2],
    pub wh_layer: u32,
    pub pal_house_shade_flags: u32,
}

const _: () = assert!(core::mem::size_of::<SpriteInstance>() == 16);
const _: () = assert!(core::mem::align_of::<SpriteInstance>() == 4);

impl SpriteInstance {
    /// Packs all sprite geometry, atlas coordinates, palette/house/shade indices, and flags.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub const fn pack(
        screen_x: i16,
        screen_y: i16,
        atlas_u: u16,
        atlas_v: u16,
        width: u16,
        height: u16,
        array_layer: u16,
        palette_id: u8,
        house_id: u8,
        shade_level: u8,
        flags: SpriteFlags,
    ) -> Self {
        let w = (width & MAX_INSTANCE_DIM) as u32;
        let h = (height & MAX_INSTANCE_DIM) as u32;
        let layer = (array_layer & MAX_ATLAS_LAYER) as u32;
        let wh_layer = w | (h << 10) | (layer << 20);

        let pal = palette_id as u32;
        let house = (house_id & MAX_HOUSE_ID) as u32;
        let shade = (shade_level & MAX_SHADE_LEVEL) as u32;
        let fl = (flags.bits() & SpriteFlags::BIT_MASK) as u32;
        let pal_house_shade_flags = pal | (house << 8) | (shade << 13) | (fl << 18);

        Self {
            screen_xy: [screen_x, screen_y],
            atlas_uv: [atlas_u, atlas_v],
            wh_layer,
            pal_house_shade_flags,
        }
    }

    /// Creates a flat-color HUD/selection quad (`SOLID_FILL | SELECTION_HUD`) using a palette index.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub const fn solid_hud_quad(
        screen_x: i16,
        screen_y: i16,
        width: u16,
        height: u16,
        palette_id: u8,
        house_id: u8,
        color_index: u8,
        extra_flags: SpriteFlags,
    ) -> Self {
        let flags = SpriteFlags::SELECTION_HUD
            .union(SpriteFlags::SOLID_FILL)
            .union(extra_flags);
        Self::pack(
            screen_x,
            screen_y,
            color_index as u16,
            0,
            width,
            height,
            0,
            palette_id,
            house_id,
            NEUTRAL_SHADE_LEVEL,
            flags,
        )
    }

    #[inline]
    pub const fn screen_x(self) -> i16 {
        self.screen_xy[0]
    }

    #[inline]
    pub const fn screen_y(self) -> i16 {
        self.screen_xy[1]
    }

    #[inline]
    pub const fn atlas_u(self) -> u16 {
        self.atlas_uv[0]
    }

    #[inline]
    pub const fn atlas_v(self) -> u16 {
        self.atlas_uv[1]
    }

    #[inline]
    pub const fn width(self) -> u16 {
        (self.wh_layer & 0x3FF) as u16
    }

    #[inline]
    pub const fn height(self) -> u16 {
        ((self.wh_layer >> 10) & 0x3FF) as u16
    }

    #[inline]
    pub const fn array_layer(self) -> u16 {
        ((self.wh_layer >> 20) & 0xFFF) as u16
    }

    #[inline]
    pub const fn palette_id(self) -> u8 {
        (self.pal_house_shade_flags & 0xFF) as u8
    }

    #[inline]
    pub const fn house_id(self) -> u8 {
        ((self.pal_house_shade_flags >> 8) & 0x1F) as u8
    }

    #[inline]
    pub const fn shade_level(self) -> u8 {
        ((self.pal_house_shade_flags >> 13) & 0x1F) as u8
    }

    #[inline]
    pub const fn flags(self) -> SpriteFlags {
        SpriteFlags(((self.pal_house_shade_flags >> 18) & 0x3FFF) as u16)
    }

    #[inline]
    pub const fn has_flag(self, flag: SpriteFlags) -> bool {
        self.flags().contains(flag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_instance_layout_and_roundtrip() {
        assert_eq!(core::mem::size_of::<SpriteInstance>(), 16);
        assert_eq!(core::mem::align_of::<SpriteInstance>(), 4);

        let flags = SpriteFlags::SHADOW_50
            .union(SpriteFlags::CHRONOSHIFT)
            .union(SpriteFlags::PSYCHIC_PULSE)
            .union(SpriteFlags::SHIELD_RIM)
            .union(SpriteFlags::FLIP_X);

        let inst = SpriteInstance::pack(-1234, 4321, 1984, 1024, 512, 256, 31, 42, 19, 27, flags);
        assert_eq!(inst.screen_x(), -1234);
        assert_eq!(inst.screen_y(), 4321);
        assert_eq!(inst.atlas_u(), 1984);
        assert_eq!(inst.atlas_v(), 1024);
        assert_eq!(inst.width(), 512);
        assert_eq!(inst.height(), 256);
        assert_eq!(inst.array_layer(), 31);
        assert_eq!(inst.palette_id(), 42);
        assert_eq!(inst.house_id(), 19);
        assert_eq!(inst.shade_level(), 27);
        assert_eq!(inst.flags(), flags);
        assert!(inst.has_flag(SpriteFlags::PSYCHIC_PULSE));
        assert!(!inst.has_flag(SpriteFlags::IRON_CURTAIN));

        let bytes = bytemuck::bytes_of(&inst);
        assert_eq!(bytes.len(), 16);
        let restored: &SpriteInstance = bytemuck::from_bytes(bytes);
        assert_eq!(*restored, inst);
    }

    #[test]
    fn solid_hud_quad_encodes_expected_flags() {
        let quad = SpriteInstance::solid_hud_quad(100, 200, 32, 4, 2, 7, 16, SpriteFlags::NONE);
        assert!(quad.has_flag(SpriteFlags::SELECTION_HUD));
        assert!(quad.has_flag(SpriteFlags::SOLID_FILL));
        assert_eq!(quad.atlas_u(), 16);
        assert_eq!(quad.shade_level(), NEUTRAL_SHADE_LEVEL);
    }
}
