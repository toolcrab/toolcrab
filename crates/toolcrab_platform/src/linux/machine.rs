//! [`MachineFacts`] from files: the OS from `/etc/os-release`, the model from DMI (else the
//! device tree on boards without DMI), the processor from `/proc/cpuinfo`, the memory from
//! `/proc/meminfo` and the boot time from `/proc/stat`. Plain Rust, tested on every OS.

use std::time::{Duration, SystemTime};

use crate::MachineFacts;

pub const OS_RELEASE: &str = "/etc/os-release";
pub const PRODUCT_NAME: &str = "/sys/devices/virtual/dmi/id/product_name";
pub const DEVICE_TREE_MODEL: &str = "/proc/device-tree/model";
pub const CPUINFO: &str = "/proc/cpuinfo";

/// What firmware writes where the vendor filled in no product name (compared ignoring case).
const PLACEHOLDERS: [&str; 12] = [
    "To Be Filled By O.E.M.",
    "To Be Filled",
    "System Product Name",
    "System Name",
    "Default string",
    "Not Applicable",
    "Not Specified",
    "None",
    "O.E.M.",
    "OEM",
    "Unknown",
    "Undefined",
];

/// `bytes` as one line of text: NULs and runs of whitespace as one space, trimmed; `None` when
/// empty or a placeholder.
fn clean(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes).replace('\0', " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let placeholder = PLACEHOLDERS
        .iter()
        .any(|placeholder| placeholder.eq_ignore_ascii_case(&text));
    (!text.is_empty() && !placeholder).then_some(text)
}

/// The model: the DMI product name, else the device tree's model.
pub fn model(product_name: Option<&[u8]>, device_tree: Option<&[u8]>) -> Option<String> {
    product_name
        .and_then(clean)
        .or_else(|| device_tree.and_then(clean))
}

/// The processor's name: the first `model name` of `/proc/cpuinfo`. ARM kernels that give only
/// `CPU implementer` and `Hardware` numbers have none.
pub fn cpu_name(cpuinfo: &str) -> Option<String> {
    cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name").then(|| clean(value.as_bytes()))?
    })
}

/// The facts from the files `read` returns by path.
pub fn facts_with(read: impl Fn(&str) -> Option<Vec<u8>>) -> MachineFacts {
    let text = |path: &str| read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    MachineFacts {
        os_version: text(OS_RELEASE).and_then(|release| super::os_release::pretty_name(&release)),
        model: model(
            read(PRODUCT_NAME).as_deref(),
            read(DEVICE_TREE_MODEL).as_deref(),
        ),
        chip: text(CPUINFO).and_then(|cpuinfo| cpu_name(&cpuinfo)),
        memory: text(super::monitor::MEMINFO)
            .and_then(|meminfo| super::monitor::memory(&meminfo).ok())
            .map(|memory| memory.total)
            .filter(|total| *total > 0),
        boot_time: read(super::monitor::STAT)
            .and_then(|stat| super::procfs::boot_us(&stat))
            .and_then(|micros| u64::try_from(micros).ok())
            .filter(|micros| *micros > 0)
            .map(|micros| SystemTime::UNIX_EPOCH + Duration::from_micros(micros)),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn machine_facts() -> MachineFacts {
    facts_with(|path| std::fs::read(path).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const X86_CPUINFO: &str = "\
processor\t: 0
vendor_id\t: GenuineIntel
model name\t: Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz
flags\t\t: fpu vme

processor\t: 1
model name\t: Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz
";
    const ARM64_CPUINFO: &str = "\
processor\t: 0
BogoMIPS\t: 108.00
CPU implementer\t: 0x41
CPU architecture: 8
CPU part\t: 0xd08
Hardware\t: BCM2835
";
    const ARM32_CPUINFO: &str = "\
processor\t: 0
model name\t: ARMv7 Processor rev 4 (v7l)
Hardware\t: BCM2835
";

    #[test]
    fn the_cpu_name_is_the_first_model_name() {
        assert_eq!(
            cpu_name(X86_CPUINFO).as_deref(),
            Some("Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz")
        );
        assert_eq!(
            cpu_name(ARM32_CPUINFO).as_deref(),
            Some("ARMv7 Processor rev 4 (v7l)")
        );
        assert_eq!(
            cpu_name("model name\t:   AMD   Ryzen 7  7840U  \n").as_deref(),
            Some("AMD Ryzen 7 7840U"),
            "runs of spaces in the name"
        );
    }

    #[test]
    fn no_readable_cpu_name_is_absent() {
        assert_eq!(cpu_name(ARM64_CPUINFO), None, "numbers only");
        assert_eq!(cpu_name(""), None);
        assert_eq!(cpu_name("model name\t:\nmodel name\t:  \n"), None);
        assert_eq!(cpu_name("model name"), None, "no colon");
        assert_eq!(
            cpu_name("model\t: 142\nmodel name\t: Chip\n").as_deref(),
            Some("Chip"),
            "`model` is another key"
        );
        assert_eq!(
            cpu_name("model name\t:\nmodel name\t: Later\n").as_deref(),
            Some("Later"),
            "an empty one is skipped"
        );
    }

    #[test]
    fn the_model_skips_placeholders_and_falls_back_to_the_device_tree() {
        assert_eq!(
            model(Some(b"ThinkPad X1 Carbon 6th\n"), None).as_deref(),
            Some("ThinkPad X1 Carbon 6th")
        );
        for placeholder in [
            &b"To Be Filled By O.E.M.\n"[..],
            b"System Product Name\n",
            b"Default string\n",
            b"default STRING",
            b"\n",
            b"",
            b"  \0",
        ] {
            assert_eq!(model(Some(placeholder), None), None, "{placeholder:?}");
            assert_eq!(
                model(Some(placeholder), Some(b"Raspberry Pi 4 Model B Rev 1.4\0")).as_deref(),
                Some("Raspberry Pi 4 Model B Rev 1.4"),
                "{placeholder:?}"
            );
        }
        assert_eq!(
            model(Some(b"Virtual Machine"), Some(b"Board")).as_deref(),
            Some("Virtual Machine"),
            "DMI first"
        );
        assert_eq!(model(None, None), None);
        assert_eq!(model(None, Some(b"\0")), None);
        assert_eq!(
            model(Some(b"Not a To Be Filled By O.E.M. name"), None).as_deref(),
            Some("Not a To Be Filled By O.E.M. name"),
            "only a whole placeholder"
        );
    }

    #[test]
    fn the_facts_come_from_their_files_and_a_missing_one_is_absent() {
        let files = |path: &str| -> Option<Vec<u8>> {
            let text: &str = match path {
                OS_RELEASE => "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n",
                PRODUCT_NAME => "Example Laptop 14\n",
                CPUINFO => X86_CPUINFO,
                "/proc/meminfo" => "MemTotal:       16303344 kB\nMemAvailable:    8000000 kB\n",
                "/proc/stat" => "cpu  1 2 3 4\nbtime 1700000000\n",
                _ => return None,
            };
            Some(text.as_bytes().to_vec())
        };
        assert_eq!(
            facts_with(files),
            MachineFacts {
                os_version: Some("Ubuntu 24.04.1 LTS".into()),
                model: Some("Example Laptop 14".into()),
                chip: Some("Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz".into()),
                memory: Some(16_303_344 * 1024),
                boot_time: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            }
        );
        assert_eq!(facts_with(|_| None), MachineFacts::default());
        let odd = |path: &str| -> Option<Vec<u8>> {
            let text: &str = match path {
                "/proc/meminfo" => "MemTotal:       0 kB\nMemAvailable: 0 kB\n",
                "/proc/stat" => "btime 0\n",
                CPUINFO => ARM64_CPUINFO,
                PRODUCT_NAME => "To Be Filled By O.E.M.",
                _ => return None,
            };
            Some(text.as_bytes().to_vec())
        };
        assert_eq!(
            facts_with(odd),
            MachineFacts::default(),
            "zeros and placeholders"
        );
    }
}
