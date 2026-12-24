//! Cross-platform CLI argument parser and zero-dependency JSON escaping utilities
//! shared by headless and native GUI (`--features gui`) modes of `ra-desktop`.

use std::path::PathBuf;

use ra_core::EditionId;

/// Preferred native GPU backend for `wgpu 30` (`--backend`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuBackendPref {
    #[default]
    Auto,
    Dx12,
    Vulkan,
    Metal,
}

impl GpuBackendPref {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(Self::Auto),
            "dx12" | "d3d12" => Ok(Self::Dx12),
            "vulkan" | "vk" => Ok(Self::Vulkan),
            "metal" | "mtl" => Ok(Self::Metal),
            other => Err(format!(
                "unsupported --backend '{other}' (expected auto|dx12|vulkan|metal)"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
        }
    }
}

/// Parsed command-line options for `ra-desktop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopConfig {
    pub edition: EditionId,
    pub resources_dir: Option<PathBuf>,
    pub mount_packs: Vec<PathBuf>,
    pub mods_dir: Option<PathBuf>,
    pub skirmish: bool,
    pub campaign: Option<u32>,
    pub headless_ticks: Option<u32>,
    pub gpu_smoke: bool,
    pub backend: GpuBackendPref,
    pub no_audio: bool,
    pub net_relay: Option<String>,
    pub width: u32,
    pub height: u32,
    pub json: bool,
    pub show_help: bool,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            edition: EditionId::Ra2,
            resources_dir: None,
            mount_packs: Vec::new(),
            mods_dir: None,
            skirmish: true,
            campaign: None,
            headless_ticks: None,
            gpu_smoke: false,
            backend: GpuBackendPref::Auto,
            no_audio: false,
            net_relay: None,
            width: 1280,
            height: 720,
            json: false,
            show_help: false,
        }
    }
}

/// Returns human-readable usage instructions for `ra-desktop`.
pub const fn usage_text() -> &'static str {
    "Red Alert Web 64-Bit Native Desktop Client\n\
     Usage: ra-desktop [OPTIONS]\n\n\
     Options:\n\
       --edition <ra2|roc|yr|mo>       Select starting edition (default: ra2)\n\
       --resources <DIR>               Mount local game resources/overlays into VFS\n\
       --mount-pack <DIR|JSON>         Verify & mount signed/unsigned CAS pack (repeatable)\n\
       --mods-dir <DIR>                Load & watch Lua 5.4 mod scripts (*.lua)\n\
       --skirmish                      Launch skirmish mode (default)\n\
       --campaign <IDX>                Launch built-in campaign mission index\n\
       --headless-ticks <N>            Run N deterministic ticks without opening a window\n\
       --gpu-smoke                     Run hardware wgpu offscreen smoke test (requires gui)\n\
       --backend <auto|dx12|vulkan|metal> Preferred wgpu backend (default: auto)\n\
       --width <PX>                    Viewport width (default: 1280)\n\
       --height <PX>                   Viewport height (default: 720)\n\
       --no-audio                      Disable cpal stereo audio output\n\
       --net-relay <ADDR>              Multiplayer relay endpoint (e.g. ws://127.0.0.1:8787)\n\
       --json                          Emit machine-readable JSON telemetry output\n\
       -h, --help                      Print this help message"
}

/// Parses an iterator of CLI arguments (excluding argv[0]) into [`DesktopConfig`].
pub fn parse_cli_args<I, S>(args: I) -> Result<DesktopConfig, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = DesktopConfig::default();
    let mut iter = args.into_iter();

    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" => {
                cfg.show_help = true;
            }
            "--edition" => {
                let val = next_val(&mut iter, "--edition")?;
                cfg.edition = EditionId::from_slug(&val).ok_or_else(|| {
                    format!("unsupported --edition '{val}' (expected ra2|roc|yr|mo)")
                })?;
            }
            "--resources" => {
                let val = next_val(&mut iter, "--resources")?;
                cfg.resources_dir = Some(PathBuf::from(val));
            }
            "--mount-pack" => {
                let val = next_val(&mut iter, "--mount-pack")?;
                cfg.mount_packs.push(PathBuf::from(val));
            }
            "--mods-dir" => {
                let val = next_val(&mut iter, "--mods-dir")?;
                cfg.mods_dir = Some(PathBuf::from(val));
            }
            "--skirmish" => {
                cfg.skirmish = true;
                cfg.campaign = None;
            }
            "--campaign" => {
                let val = next_val(&mut iter, "--campaign")?;
                let idx = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --campaign index '{val}'"))?;
                cfg.campaign = Some(idx);
                cfg.skirmish = false;
            }
            "--headless-ticks" => {
                let val = next_val(&mut iter, "--headless-ticks")?;
                let ticks = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --headless-ticks value '{val}'"))?;
                cfg.headless_ticks = Some(ticks);
            }
            "--gpu-smoke" => {
                cfg.gpu_smoke = true;
            }
            "--backend" => {
                let val = next_val(&mut iter, "--backend")?;
                cfg.backend = GpuBackendPref::parse(&val)?;
            }
            "--width" => {
                let val = next_val(&mut iter, "--width")?;
                let w = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --width value '{val}'"))?;
                cfg.width = w.clamp(160, 2560);
            }
            "--height" => {
                let val = next_val(&mut iter, "--height")?;
                let h = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --height value '{val}'"))?;
                cfg.height = h.clamp(120, 1440);
            }
            "--no-audio" => {
                cfg.no_audio = true;
            }
            "--net-relay" => {
                let val = next_val(&mut iter, "--net-relay")?;
                cfg.net_relay = Some(val);
            }
            "--json" => {
                cfg.json = true;
            }
            other => {
                return Err(format!("unknown argument '{other}' (run with --help)"));
            }
        }
    }

    Ok(cfg)
}

fn next_val<I, S>(iter: &mut I, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = S>,
    S: AsRef<str>,
{
    iter.next()
        .map(|s| s.as_ref().to_owned())
        .ok_or_else(|| format!("missing value for {flag}"))
}

/// Escapes a string safely for embedding inside a JSON string literal (zero external deps).
pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}
