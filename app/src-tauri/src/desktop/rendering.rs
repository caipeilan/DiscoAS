//! One immutable rendering policy shared by every WebView in this process.
use tauri::Manager;

pub struct ActiveRendering(pub String);

pub fn browser_args(app: &tauri::AppHandle) -> String {
    arguments(&app.state::<ActiveRendering>().0)
}

fn arguments(mode: &str) -> String {
    // Preserve Wry's default disabled browser-only UI when adding GPU switches.
    let defaults = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
    let mode = match mode {
        "integrated" => " --force_low_power_gpu",
        "discrete" => " --force_high_performance_gpu",
        "cpu" => " --disable-gpu",
        _ => "",
    };
    // The transparent discovery window covers the entire work area, but the
    // hand underneath is still visible. All windows share one WebView2 profile.
    format!("{defaults} --disable-backgrounding-occluded-windows{mode}")
}

#[cfg(test)]
mod tests {
    use super::arguments;

    #[test]
    fn transparent_overlays_keep_animation_frames_in_every_rendering_mode() {
        for (mode, gpu) in [
            ("auto", None),
            ("integrated", Some("--force_low_power_gpu")),
            ("discrete", Some("--force_high_performance_gpu")),
            ("cpu", Some("--disable-gpu")),
        ] {
            let args = arguments(mode);
            let mut flags = args.split_whitespace();
            assert!(flags.next().unwrap().starts_with("--disable-features="));
            assert_eq!(flags.next(), Some("--disable-backgrounding-occluded-windows"));
            assert_eq!(flags.next(), gpu);
            assert_eq!(flags.next(), None);
        }
    }
}

