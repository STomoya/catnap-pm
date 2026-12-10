use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

const LABEL: &str = "dev.catnap";

pub fn install(config: Option<&Path>, allow_any_interface: bool) -> anyhow::Result<()> {
    let home = macos_home()?;
    let config = config
        .map(std::fs::canonicalize)
        .transpose()
        .context("resolving --config")?;
    let exe = std::env::current_exe().context("locating the catnap binary")?;
    std::fs::create_dir_all(home.join("Library/Logs/catnap"))?;
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents)?;
    let path = agents.join(format!("{LABEL}.plist"));
    std::fs::write(
        &path,
        plist(&exe, config.as_deref(), &home, allow_any_interface),
    )?;
    launchctl(&["bootstrap", &gui_domain(), &path.to_string_lossy()])
}

pub fn uninstall() -> anyhow::Result<()> {
    let home = macos_home()?;
    let path = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
    launchctl(&["bootout", &format!("{}/{LABEL}", gui_domain())])?;
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

// A LaunchAgent belongs to the logged-in user; running it as root would create root-owned data.
fn macos_home() -> anyhow::Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        bail!(
            "service install is macOS only; on Linux use packaging/systemd/catnap.service (see README)"
        );
    }
    if rustix::process::geteuid().is_root() {
        bail!("run `catnap service` as your own user, not root");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

fn gui_domain() -> String {
    format!("gui/{}", rustix::process::getuid().as_raw())
}

fn launchctl(args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("launchctl")
        .args(args)
        .status()
        .context("running launchctl")?;
    if !status.success() {
        bail!("launchctl {} failed with {status}", args.join(" "));
    }
    Ok(())
}

// launchd does not pass the installing shell's flags or environment, so the plist must carry them.
pub fn plist(exe: &Path, config: Option<&Path>, home: &Path, allow_any_interface: bool) -> String {
    let mut args = vec![exe.to_string_lossy().into_owned()];
    if let Some(c) = config {
        args.push("--config".into());
        args.push(c.to_string_lossy().into_owned());
    }
    if allow_any_interface {
        args.push("--allow-any-interface".into());
    }
    args.push("serve".into());
    let args: String = args
        .iter()
        .map(|a| format!("        <string>{}</string>\n", xml_escape(a)))
        .collect();
    let log = xml_escape(
        &home
            .join("Library/Logs/catnap/catnap.log")
            .to_string_lossy(),
    );
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{args}    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_contains_args_and_keepalive() {
        let p = plist(
            Path::new("/opt/catnap & co/catnap"),
            Some(Path::new("/Users/me/catnap.toml")),
            Path::new("/Users/me"),
            false,
        );
        assert!(p.contains("<string>dev.catnap</string>"), "{p}");
        assert!(
            p.contains("<string>/opt/catnap &amp; co/catnap</string>"),
            "{p}"
        );
        assert!(
            p.contains("<string>--config</string>\n        <string>/Users/me/catnap.toml</string>"),
            "{p}"
        );
        assert!(p.contains("<string>serve</string>"), "{p}");
        assert!(p.contains("<key>RunAtLoad</key>\n    <true/>"), "{p}");
        assert!(p.contains("<key>KeepAlive</key>\n    <true/>"), "{p}");
        assert!(
            p.contains("<string>/Users/me/Library/Logs/catnap/catnap.log</string>"),
            "{p}"
        );
    }

    #[test]
    fn plist_without_config_omits_flag() {
        let p = plist(
            Path::new("/usr/local/bin/catnap"),
            None,
            Path::new("/Users/me"),
            false,
        );
        assert!(!p.contains("--config"), "{p}");
        assert!(!p.contains("--allow-any-interface"), "{p}");
    }

    #[test]
    fn plist_carries_allow_any_interface() {
        let p = plist(
            Path::new("/usr/local/bin/catnap"),
            None,
            Path::new("/Users/me"),
            true,
        );
        assert!(
            p.contains("<string>--allow-any-interface</string>\n        <string>serve</string>"),
            "{p}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_refuses() {
        let e = install(None, false).unwrap_err().to_string();
        assert!(e.contains("macOS only"), "{e}");
        assert!(uninstall().unwrap_err().to_string().contains("macOS only"));
    }
}
