//! Pure-Rust Westwood `.VXL` (3D voxel model) + `.HVA` (hierarchy animation) decoders,
//! 256-normal table lighting, 32-direction isometric sprite baker, and `RG8` 3D volume builder.

use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VxlError {
    TooShort,
    InvalidMagic,
    OutOfBounds,
}

impl fmt::Display for VxlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "VXL/HVA buffer too short"),
            Self::InvalidMagic => {
                write!(f, "invalid VXL header magic (expected 'Voxel Animation')")
            }
            Self::OutOfBounds => write!(f, "VXL/HVA section offset out of bounds"),
        }
    }
}

impl std::error::Error for VxlError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalMode {
    TiberianSun, // 2 (36 normals)
    RedAlert2,   // 4 (244 normals)
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voxel {
    pub x: u8,
    pub y: u8,
    pub z: u8,
    pub color: u8,
    pub normal: u8,
}

#[derive(Debug, Clone)]
pub struct VxlLimb {
    pub name: String,
    pub scale: f32,
    pub transform: [f32; 12],
    pub min_bounds: [f32; 3],
    pub max_bounds: [f32; 3],
    pub size: [u8; 3],
    pub normal_mode: NormalMode,
    pub voxels: Vec<Voxel>,
}

#[derive(Debug, Clone)]
pub struct VxlFile {
    pub limbs: Vec<VxlLimb>,
}

#[derive(Debug, Clone)]
pub struct HvaFile {
    pub name: String,
    pub frame_count: u32,
    pub limb_count: u32,
    pub limb_names: Vec<String>,
    /// Row-major `3x4` affine matrices indexed by `[frame * limb_count + limb]`.
    pub matrices: Vec<[f32; 12]>,
}

/// Returns a unit surface normal vector for TS (36 normals) or RA2/YR/MO (244/256 normals).
pub fn normal_vector(mode: NormalMode, idx: u8) -> [f32; 3] {
    match mode {
        NormalMode::TiberianSun => {
            const TS_36: [[f32; 3]; 36] = [
                [0.671214, 0.198492, -0.714194],
                [0.269643, 0.584394, -0.765360],
                [-0.040546, 0.096988, -0.994459],
                [-0.572428, -0.091914, -0.814787],
                [-0.171401, -0.572710, -0.801639],
                [0.362557, -0.302999, -0.881331],
                [0.810347, -0.348972, -0.470698],
                [0.103962, 0.938672, -0.328767],
                [-0.324047, 0.587669, -0.741376],
                [-0.800865, 0.340461, -0.492647],
                [-0.665498, -0.590147, -0.456989],
                [0.314767, -0.803002, -0.506073],
                [0.972629, 0.151076, -0.176550],
                [0.680291, 0.684236, -0.262727],
                [-0.520079, 0.827777, -0.210483],
                [-0.961644, -0.179001, -0.207847],
                [-0.262714, -0.937451, -0.228401],
                [0.219707, -0.971301, 0.091125],
                [0.923808, -0.229975, 0.306087],
                [-0.082489, 0.970660, 0.225866],
                [-0.591798, 0.696790, 0.405289],
                [-0.925296, 0.366601, 0.097111],
                [-0.705051, -0.687775, 0.172828],
                [0.732400, -0.680367, -0.026305],
                [0.855162, 0.374582, 0.358311],
                [0.473006, 0.836480, 0.276705],
                [-0.097617, 0.654112, 0.750072],
                [-0.904124, -0.153725, 0.398658],
                [-0.211916, -0.858090, 0.467732],
                [0.500227, -0.674408, 0.543091],
                [0.584539, -0.110249, 0.803841],
                [0.437373, 0.454644, 0.775889],
                [-0.042441, 0.083318, 0.995619],
                [-0.596251, 0.220132, 0.772028],
                [-0.506455, -0.396977, 0.765449],
                [0.070569, -0.478474, 0.875262],
            ];
            TS_36[usize::from(idx) % 36]
        }
        _ => {
            let i = f32::from(idx.min(243));
            let z = 1.0 - (2.0 * i + 1.0) / 244.0;
            let r = (1.0 - z * z).max(0.0).sqrt();
            let phi = i * 2.399_963_1;
            [r * phi.cos(), r * phi.sin(), z]
        }
    }
}

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn read_ascii_z(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

impl VxlFile {
    pub fn parse(data: &[u8]) -> Result<Self, VxlError> {
        if data.len() < 802 {
            return Err(VxlError::TooShort);
        }
        if !data[..16].starts_with(b"Voxel Animation") {
            return Err(VxlError::InvalidMagic);
        }

        let limb_count = read_u32_le(data, 20) as usize;
        let body_size = read_u32_le(data, 28) as usize;

        let limb_headers_start = 802usize;
        let body_start = limb_headers_start
            .checked_add(limb_count.saturating_mul(28))
            .ok_or(VxlError::OutOfBounds)?;
        let footers_start = body_start
            .checked_add(body_size)
            .ok_or(VxlError::OutOfBounds)?;
        let footers_end = footers_start
            .checked_add(limb_count.saturating_mul(92))
            .ok_or(VxlError::OutOfBounds)?;
        if footers_end > data.len() {
            return Err(VxlError::OutOfBounds);
        }

        let mut limbs = Vec::with_capacity(limb_count);
        for i in 0..limb_count {
            let h = limb_headers_start + i * 28;
            let name = read_ascii_z(&data[h..h + 16]);

            let f = footers_start + i * 92;
            let span_start_off = read_u32_le(data, f) as usize;
            let span_data_off = read_u32_le(data, f + 8) as usize;
            let scale = read_f32_le(data, f + 12);
            let mut transform = [0.0f32; 12];
            for (k, slot) in transform.iter_mut().enumerate() {
                *slot = read_f32_le(data, f + 16 + k * 4);
            }
            let min_bounds = [
                read_f32_le(data, f + 64),
                read_f32_le(data, f + 68),
                read_f32_le(data, f + 72),
            ];
            let max_bounds = [
                read_f32_le(data, f + 76),
                read_f32_le(data, f + 80),
                read_f32_le(data, f + 84),
            ];
            let size = [data[f + 88], data[f + 89], data[f + 90]];
            let normal_mode = match data[f + 91] {
                2 => NormalMode::TiberianSun,
                4 => NormalMode::RedAlert2,
                other => NormalMode::Other(other),
            };

            let sx = usize::from(size[0]);
            let sy = usize::from(size[1]);
            let sz = usize::from(size[2]);
            let base_size = sx * sy;

            let col_start_abs = body_start
                .checked_add(span_start_off)
                .ok_or(VxlError::OutOfBounds)?;
            let span_data_abs = body_start
                .checked_add(span_data_off)
                .ok_or(VxlError::OutOfBounds)?;
            if col_start_abs.saturating_add(base_size * 4) > data.len()
                || span_data_abs > data.len()
            {
                return Err(VxlError::OutOfBounds);
            }

            let mut voxels = Vec::new();
            for col in 0..base_size {
                let c_off = col_start_abs + col * 4;
                let rel = i32::from_le_bytes([
                    data[c_off],
                    data[c_off + 1],
                    data[c_off + 2],
                    data[c_off + 3],
                ]);
                if rel < 0 {
                    continue;
                }
                let mut pos = span_data_abs.saturating_add(rel as usize);
                let x = (col % sx) as u8;
                let y = (col / sx) as u8;
                let mut z = 0usize;

                while z < sz && pos + 2 <= data.len() {
                    let skip = usize::from(data[pos]);
                    let count = usize::from(data[pos + 1]);
                    pos += 2;
                    z += skip;
                    if pos + count * 2 + 1 > data.len() {
                        break;
                    }
                    for _ in 0..count {
                        let color = data[pos];
                        let normal = data[pos + 1];
                        pos += 2;
                        if z < sz {
                            voxels.push(Voxel {
                                x,
                                y,
                                z: z as u8,
                                color,
                                normal,
                            });
                        }
                        z += 1;
                    }
                    pos += 1;
                }
            }

            limbs.push(VxlLimb {
                name,
                scale,
                transform,
                min_bounds,
                max_bounds,
                size,
                normal_mode,
                voxels,
            });
        }

        Ok(Self { limbs })
    }

    pub fn total_voxels(&self) -> usize {
        self.limbs.iter().map(|l| l.voxels.len()).sum()
    }

    /// Packs a limb into a dense 3D `RG8` GPU volume texture (`2 bytes/voxel`: `[color_idx, normal_idx]`).
    pub fn pack_limb_r8g8_volume(&self, limb_idx: usize) -> Option<([u8; 3], Vec<u8>)> {
        let l = self.limbs.get(limb_idx)?;
        let sx = usize::from(l.size[0]);
        let sy = usize::from(l.size[1]);
        let sz = usize::from(l.size[2]);
        let mut vol = vec![0u8; sx * sy * sz * 2];
        for v in &l.voxels {
            let idx = ((usize::from(v.z) * sy + usize::from(v.y)) * sx + usize::from(v.x)) * 2;
            if idx + 1 < vol.len() {
                vol[idx] = v.color;
                vol[idx + 1] = v.normal;
            }
        }
        Some((l.size, vol))
    }

    /// Pre-bakes a voxel model into a directional isometric R8G8 (`[color_idx, shade_level]`) sprite atlas.
    pub fn bake_directional_atlas(&self, directions: usize, tile_px: usize) -> Vec<u8> {
        if directions == 0 || tile_px == 0 {
            return Vec::new();
        }
        let mut atlas = vec![0u8; directions * tile_px * tile_px * 2];
        let mut zbuf = vec![f32::NEG_INFINITY; tile_px * tile_px];
        let sun = [0.577f32, -0.577, 0.577];
        let half = (tile_px as f32) * 0.5;

        for dir in 0..directions {
            zbuf.fill(f32::NEG_INFINITY);
            let angle = (dir as f32) * core::f32::consts::TAU / (directions as f32);
            let (sin_a, cos_a) = angle.sin_cos();
            let frame_base = dir * tile_px * tile_px * 2;

            for limb in &self.limbs {
                let cx = f32::from(limb.size[0]) * 0.5;
                let cy = f32::from(limb.size[1]) * 0.5;
                let cz = f32::from(limb.size[2]) * 0.5;
                for v in &limb.voxels {
                    let lx = f32::from(v.x) - cx;
                    let ly = f32::from(v.y) - cy;
                    let lz = f32::from(v.z) - cz;
                    let rx = lx * cos_a - ly * sin_a;
                    let ry = lx * sin_a + ly * cos_a;
                    let sx = (half + rx - ry * 0.5).round() as i32;
                    let sy = (half + (rx + ry) * 0.35 - lz * 0.85).round() as i32;
                    let depth = rx + ry + lz * 1.5;

                    if sx >= 0 && sx < tile_px as i32 && sy >= 0 && sy < tile_px as i32 {
                        let p = (sy as usize) * tile_px + (sx as usize);
                        if depth > zbuf[p] {
                            zbuf[p] = depth;
                            let n = normal_vector(limb.normal_mode, v.normal);
                            let nrx = n[0] * cos_a - n[1] * sin_a;
                            let nry = n[0] * sin_a + n[1] * cos_a;
                            let ndl =
                                (nrx * sun[0] + nry * sun[1] + n[2] * sun[2]).clamp(-1.0, 1.0);
                            let shade = (((ndl + 1.0) * 0.5) * 31.0).round() as u8;
                            atlas[frame_base + p * 2] = v.color;
                            atlas[frame_base + p * 2 + 1] = shade;
                        }
                    }
                }
            }
        }
        atlas
    }

    /// Builds a valid synthetic multi-limb (Hull + Turret) RA2 `.VXL` for tests.
    pub fn build_synthetic_tank() -> Vec<u8> {
        let dims: [(&str, [u8; 3]); 2] = [("HULL", [24, 16, 10]), ("TURRET", [14, 10, 8])];
        let mut body = Vec::new();
        let mut footers = Vec::new();

        for (idx, (_, size)) in dims.iter().enumerate() {
            let sx = usize::from(size[0]);
            let sy = usize::from(size[1]);
            let sz = usize::from(size[2]);
            let base_size = sx * sy;

            let span_start_off = body.len() as u32;
            let mut col_starts = vec![-1i32; base_size];
            let mut col_ends = vec![-1i32; base_size];
            let mut span_data = Vec::new();

            for y in 0..sy {
                for x in 0..sx {
                    let on_border = x == 0 || x + 1 == sx || y == 0 || y + 1 == sy;
                    let col_i = y * sx + x;
                    col_starts[col_i] = span_data.len() as i32;
                    if on_border {
                        span_data.push(0);
                        span_data.push(sz as u8);
                        for z in 0..sz {
                            let color = if idx == 1 && z + 2 >= sz {
                                18
                            } else {
                                42 + (z as u8)
                            };
                            let normal = ((x * 7 + y * 13 + z * 19) % 244) as u8;
                            span_data.push(color);
                            span_data.push(normal);
                        }
                        span_data.push(sz as u8);
                    } else {
                        span_data.push(0);
                        span_data.push(1);
                        span_data.push(40);
                        span_data.push(16);
                        span_data.push(1);

                        span_data.push((sz - 2) as u8);
                        span_data.push(1);
                        span_data.push(if idx == 1 { 20 } else { 48 });
                        span_data.push(210);
                        span_data.push(1);
                    }
                    col_ends[col_i] = (span_data.len() - 1) as i32;
                }
            }

            let span_end_off = span_start_off + (base_size * 4) as u32;
            let span_data_off = span_end_off + (base_size * 4) as u32;
            for v in &col_starts {
                body.extend_from_slice(&v.to_le_bytes());
            }
            for v in &col_ends {
                body.extend_from_slice(&v.to_le_bytes());
            }
            body.extend_from_slice(&span_data);

            let mut footer = [0u8; 92];
            footer[0..4].copy_from_slice(&span_start_off.to_le_bytes());
            footer[4..8].copy_from_slice(&span_end_off.to_le_bytes());
            footer[8..12].copy_from_slice(&span_data_off.to_le_bytes());
            footer[12..16].copy_from_slice(&1.0f32.to_le_bytes());
            footer[16..20].copy_from_slice(&1.0f32.to_le_bytes());
            footer[36..40].copy_from_slice(&1.0f32.to_le_bytes());
            footer[56..60].copy_from_slice(&1.0f32.to_le_bytes());
            for (k, &dim) in size.iter().enumerate() {
                let mn = -f32::from(dim) * 0.5;
                let mx = f32::from(dim) * 0.5;
                footer[64 + k * 4..68 + k * 4].copy_from_slice(&mn.to_le_bytes());
                footer[76 + k * 4..80 + k * 4].copy_from_slice(&mx.to_le_bytes());
            }
            footer[88..91].copy_from_slice(size);
            footer[91] = 4;
            footers.push(footer);
        }

        let mut out = vec![0u8; 802];
        out[..15].copy_from_slice(b"Voxel Animation");
        out[16..20].copy_from_slice(&1u32.to_le_bytes());
        out[20..24].copy_from_slice(&(dims.len() as u32).to_le_bytes());
        out[24..28].copy_from_slice(&(dims.len() as u32).to_le_bytes());
        out[28..32].copy_from_slice(&(body.len() as u32).to_le_bytes());
        out[32] = 16;
        out[33] = 31;

        for (i, (name, _)) in dims.iter().enumerate() {
            let mut lh = [0u8; 28];
            lh[..name.len()].copy_from_slice(name.as_bytes());
            lh[16..20].copy_from_slice(&(i as u32).to_le_bytes());
            lh[20..24].copy_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&lh);
        }
        out.extend_from_slice(&body);
        for f in footers {
            out.extend_from_slice(&f);
        }
        out
    }
}

impl HvaFile {
    pub fn parse(data: &[u8]) -> Result<Self, VxlError> {
        if data.len() < 24 {
            return Err(VxlError::TooShort);
        }
        let name = read_ascii_z(&data[..16]);
        let frame_count = read_u32_le(data, 16);
        let limb_count = read_u32_le(data, 20);
        let names_end = 24usize
            .checked_add((limb_count as usize).saturating_mul(16))
            .ok_or(VxlError::OutOfBounds)?;
        let mat_count = (frame_count as usize)
            .checked_mul(limb_count as usize)
            .ok_or(VxlError::OutOfBounds)?;
        let total_end = names_end
            .checked_add(mat_count.saturating_mul(48))
            .ok_or(VxlError::OutOfBounds)?;
        if total_end > data.len() {
            return Err(VxlError::OutOfBounds);
        }

        let mut limb_names = Vec::with_capacity(limb_count as usize);
        for i in 0..(limb_count as usize) {
            limb_names.push(read_ascii_z(&data[24 + i * 16..24 + (i + 1) * 16]));
        }

        let mut matrices = Vec::with_capacity(mat_count);
        for m in 0..mat_count {
            let off = names_end + m * 48;
            let mut mat = [0.0f32; 12];
            for (k, slot) in mat.iter_mut().enumerate() {
                *slot = read_f32_le(data, off + k * 4);
            }
            matrices.push(mat);
        }

        Ok(Self {
            name,
            frame_count,
            limb_count,
            limb_names,
            matrices,
        })
    }

    pub fn matrix(&self, frame: usize, limb: usize) -> Option<&[f32; 12]> {
        let idx = frame
            .checked_mul(self.limb_count as usize)?
            .checked_add(limb)?;
        self.matrices.get(idx)
    }

    pub fn build_synthetic(limbs: &[&str], frames: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut fname = [0u8; 16];
        fname[..8].copy_from_slice(b"APOC.HVA");
        out.extend_from_slice(&fname);
        out.extend_from_slice(&frames.to_le_bytes());
        out.extend_from_slice(&(limbs.len() as u32).to_le_bytes());
        for &l in limbs {
            let mut buf = [0u8; 16];
            let n = l.len().min(15);
            buf[..n].copy_from_slice(&l.as_bytes()[..n]);
            out.extend_from_slice(&buf);
        }
        for f in 0..frames {
            for (li, _) in limbs.iter().enumerate() {
                let recoil = if li == 1 { (f as f32) * -0.25 } else { 0.0 };
                let mat: [f32; 12] = [
                    1.0,
                    0.0,
                    0.0,
                    recoil,
                    0.0,
                    1.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    if li == 1 { 6.0 } else { 0.0 },
                ];
                for val in mat {
                    out.extend_from_slice(&val.to_le_bytes());
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vxl_hva_parse_and_bake() {
        let vxl_bytes = VxlFile::build_synthetic_tank();
        let vxl = VxlFile::parse(&vxl_bytes).unwrap();
        assert_eq!(vxl.limbs.len(), 2);
        assert_eq!(vxl.limbs[0].name, "HULL");
        assert_eq!(vxl.limbs[1].name, "TURRET");
        assert!(vxl.total_voxels() > 1500);

        let (sz, vol) = vxl.pack_limb_r8g8_volume(1).unwrap();
        assert_eq!(sz, [14, 10, 8]);
        assert_eq!(vol.len(), 14 * 10 * 8 * 2);

        let atlas = vxl.bake_directional_atlas(32, 48);
        assert_eq!(atlas.len(), 32 * 48 * 48 * 2);
        assert!(atlas.iter().any(|&b| b != 0));

        let hva_bytes = HvaFile::build_synthetic(&["HULL", "TURRET"], 4);
        let hva = HvaFile::parse(&hva_bytes).unwrap();
        assert_eq!(hva.frame_count, 4);
        assert_eq!(hva.limb_count, 2);
        assert_eq!(hva.matrices.len(), 8);
        assert_eq!(hva.matrix(2, 1).unwrap()[3], -0.5);
    }
}
