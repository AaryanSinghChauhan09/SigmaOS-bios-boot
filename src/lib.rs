#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-bios-boot: UEFI boot-entry management via `efibootmgr`.
//!
//! Real implementation: lists, creates, deletes, and reorders NVRAM
//! boot entries through `efibootmgr` (`SIGMAOS_EFIBOOTMGR`
//! overridable). Parses the real `efibootmgr` output format —
//! `BootCurrent`, `Timeout`, `BootOrder`, and `BootXXXX*` entries —
//! and validates entry numbers before mutating. Fail-fast on backend
//! errors.

use std::fmt;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug)]
pub enum BootError {
    BackendNotFound,
    BackendFailed { args: Vec<String>, stderr: String },
    Parse(String),
    InvalidEntry(String),
    InvalidTimeout(u32),
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendNotFound => write!(f, "efibootmgr not found"),
            Self::BackendFailed { args, stderr } => {
                write!(f, "efibootmgr {} failed: {}", args.join(" "), stderr.trim())
            }
            Self::Parse(m) => write!(f, "efibootmgr output parse error: {m}"),
            Self::InvalidEntry(e) => write!(f, "invalid boot entry: {e}"),
            Self::InvalidTimeout(t) => write!(f, "invalid boot timeout: {t}"),
        }
    }
}

impl std::error::Error for BootError {}

/// One UEFI NVRAM boot entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootEntry {
    /// 4-hex-digit entry number, e.g. "0000".
    pub number: String,
    /// Whether the entry is active (`*` in efibootmgr output).
    pub active: bool,
    /// Human-readable label, e.g. "ubuntu".
    pub label: String,
    /// Device/path options, e.g. `HD(1,GPT,...)/File(\\EFI\\ubuntu\\shimx64.efi)`.
    pub options: String,
}

impl BootEntry {
    /// Parse one `BootXXXX[*] label\toptions` line.
    pub fn parse_line(line: &str) -> Result<Option<Self>, BootError> {
        let line = line.trim_end();
        if !line.starts_with("Boot") {
            return Ok(None);
        }
        // Boot0000* ubuntu\tHD(...)
        let rest = line[4..].trim_start();
        // Number is 4 hex digits, optionally followed by `*` (active).
        if rest.len() < 4 {
            return Ok(None);
        }
        let num = &rest[..4];
        if !num.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let mut rest = rest[4..].trim_start();
        let mut active = false;
        if let Some(stripped) = rest.strip_prefix('*') {
            active = true;
            rest = stripped.trim_start();
        }
        // Skip any whitespace between number/* and label.
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            // `Boot2002* EFI Network	` — label follows after space; the
            // split below handles it, but a bare `BootXXXX` line is not
            // an entry.
        }
        // label is up to first tab; options are the remainder.
        let (label, options) = match rest.split_once('\t') {
            Some((l, o)) => (l.trim().to_string(), o.trim().to_string()),
            None => (rest.trim().to_string(), String::new()),
        };
        Ok(Some(Self {
            number: num.to_ascii_uppercase(),
            active,
            label,
            options,
        }))
    }
}

/// Parsed efibootmgr status output.
#[derive(Debug, Clone, Default)]
pub struct BootStatus {
    pub boot_current: Option<String>,
    pub boot_order: Vec<String>,
    pub timeout_seconds: Option<u32>,
    pub entries: Vec<BootEntry>,
}

/// efibootmgr backend handle.
pub struct BiosBoot {
    bin: PathBuf,
}

impl BiosBoot {
    /// `$SIGMAOS_EFIBOOTMGR` override, else `efibootmgr` on PATH.
    pub fn new() -> Self {
        let bin = std::env::var_os("SIGMAOS_EFIBOOTMGR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("efibootmgr"));
        Self { bin }
    }

    fn run(&self, args: &[&str]) -> Result<String, BootError> {
        let out = Command::new(&self.bin)
            .args(args)
            .output()
            .map_err(|_| BootError::BackendNotFound)?;
        if !out.status.success() {
            return Err(BootError::BackendFailed {
                args: args.iter().map(|s| s.to_string()).collect(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Full status: `efibootmgr` (no args).
    pub fn status(&self) -> Result<BootStatus, BootError> {
        let text = self.run(&[])?;
        parse_status(&text)
    }

    /// Verbose status: `efibootmgr -v` (includes device-path dumps).
    pub fn status_verbose(&self) -> Result<String, BootError> {
        self.run(&["-v"])
    }

    /// List boot entries only.
    pub fn entries(&self) -> Result<Vec<BootEntry>, BootError> {
        Ok(self.status()?.entries)
    }

    /// Create a boot entry: `efibootmgr -c -L <label> -l <loader>` plus
    /// optional `-d <disk> -p <part> -u -k <key> -r <hd>` etc.
    /// `extra` carries additional efibootmgr flags verbatim.
    pub fn create(&self, label: &str, loader: &str, extra: &[String]) -> Result<String, BootError> {
        if label.trim().is_empty() || loader.trim().is_empty() {
            return Err(BootError::Parse(
                "label and loader must not be empty".into(),
            ));
        }
        let mut args = vec![
            "-c".to_string(),
            "-L".into(),
            label.to_string(),
            "-l".into(),
            loader.to_string(),
        ];
        args.extend(extra.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs).map(|_| args.join(" "))
    }

    /// Delete a boot entry by number: `efibootmgr -b <hex> -B`.
    pub fn delete(&self, entry: &str) -> Result<(), BootError> {
        validate_entry(entry)?;
        self.run(&["-b", entry, "-B"]).map(|_| ())
    }

    /// Set BootNext (one-shot next boot): `efibootmgr -n <hex>`.
    pub fn boot_next(&self, entry: &str) -> Result<(), BootError> {
        validate_entry(entry)?;
        self.run(&["-n", entry]).map(|_| ())
    }

    /// Set BootOrder: `efibootmgr -o <hex>,<hex>,...`.
    pub fn set_boot_order(&self, order: &[String]) -> Result<(), BootError> {
        for e in order {
            validate_entry(e)?;
        }
        self.run(&["-o", &order.join(",")]).map(|_| ())
    }

    /// Set boot menu timeout in seconds: `efibootmgr -t <secs>`.
    pub fn set_timeout(&self, seconds: u32) -> Result<(), BootError> {
        if seconds > 3600 {
            return Err(BootError::InvalidTimeout(seconds));
        }
        self.run(&["-t", &seconds.to_string()]).map(|_| ())
    }
}

impl Default for BiosBoot {
    fn default() -> Self {
        Self::new()
    }
}

fn validate_entry(entry: &str) -> Result<(), BootError> {
    if entry.len() == 4 && entry.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(BootError::InvalidEntry(entry.to_string()))
    }
}

/// Parse `efibootmgr` text output into BootStatus.
pub fn parse_status(text: &str) -> Result<BootStatus, BootError> {
    let mut st = BootStatus::default();
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("BootCurrent:") {
            st.boot_current = Some(v.trim().to_string());
        } else if let Some(v) = t.strip_prefix("BootOrder:") {
            st.boot_order = v
                .trim()
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        } else if let Some(v) = t.strip_prefix("Timeout:") {
            // "Timeout: 0 seconds" or "Timeout: N seconds"
            if let Some(num) = v.split_whitespace().next() {
                st.timeout_seconds = num.parse::<u32>().ok();
            }
        } else if t.starts_with("Boot") {
            if let Some(e) = BootEntry::parse_line(t)? {
                st.entries.push(e);
            }
        }
    }
    if st.boot_current.is_none() && st.entries.is_empty() {
        return Err(BootError::Parse("no efibootmgr data in output".into()));
    }
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BootCurrent: 0000\nTimeout: 5 seconds\nBootOrder: 0000,2001,2002\nBoot0000* ubuntu\tHD(1,GPT,abc)/File(\\EFI\\ubuntu\\shimx64.efi)\nBoot2001  EFI USB Device\tRC\nBoot2002* EFI Network\t\n";

    #[test]
    fn test_parse_status() {
        let st = parse_status(SAMPLE).unwrap();
        assert_eq!(st.boot_current.as_deref(), Some("0000"));
        assert_eq!(st.timeout_seconds, Some(5));
        assert_eq!(st.boot_order, vec!["0000", "2001", "2002"]);
        assert_eq!(st.entries.len(), 3);
        assert!(st.entries[0].active);
        assert_eq!(st.entries[0].label, "ubuntu");
        assert!(st.entries[0].options.contains("shimx64.efi"));
        assert!(!st.entries[1].active);
        assert_eq!(st.entries[2].label, "EFI Network");
        assert!(st.entries[2].options.is_empty());
    }

    #[test]
    fn test_parse_entry_line() {
        let e = BootEntry::parse_line("Boot0001* My OS\tHD(2)\n")
            .unwrap()
            .unwrap();
        assert_eq!(e.number, "0001");
        assert!(e.active);
        assert_eq!(e.label, "My OS");
        assert_eq!(e.options, "HD(2)");
        assert!(BootEntry::parse_line("BootCurrent: 0000")
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_parse_status_garbage() {
        assert!(parse_status("hello world").is_err());
    }

    #[test]
    fn test_validate_entry() {
        assert!(validate_entry("000A").is_ok());
        assert!(validate_entry("ZZZZ").is_err());
        assert!(validate_entry("123").is_err());
    }

    #[test]
    fn test_mutations_validate() {
        std::env::set_var("SIGMAOS_EFIBOOTMGR", "/bin/true");
        let b = BiosBoot::new();
        assert!(b.delete("bad").is_err());
        assert!(b.boot_next("bad").is_err());
        assert!(b.set_boot_order(&["0000".into(), "nope".into()]).is_err());
        assert!(b.set_timeout(99999).is_err());
        assert!(b.set_timeout(10).is_ok());
        std::env::remove_var("SIGMAOS_EFIBOOTMGR");
    }
}
