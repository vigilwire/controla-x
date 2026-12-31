use crate::root::read_text;
use crate::Root;

const PACMAN: &str = "var/lib/pacman/local";

/// The names and versions of the installed pacman packages, from the folder
/// names `<name>-<version>-<rel>` alone.
pub(crate) struct Packages(Vec<(String, String)>);

impl Packages {
    /// `None` if there is no pacman: not Arch.
    pub(crate) fn read(root: &Root) -> Option<Self> {
        let names = root.list(PACMAN)?;
        let dir = root.path(PACMAN);
        let names = names
            .into_iter()
            .filter(|n| dir.join(n).is_dir())
            .filter_map(|n| {
                let mut parts = n.rsplitn(3, '-');
                let (rel, version, name) = (parts.next()?, parts.next()?, parts.next()?);
                let whole = !rel.is_empty() && !version.is_empty() && !name.is_empty();
                whole.then(|| (name.to_string(), version.to_string()))
            })
            .collect();
        Some(Packages(names))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n == name)
    }

    /// The pkgver alone: no `<epoch>:` in front, no `-<rel>`.
    pub(crate) fn version(&self, name: &str) -> Option<&str> {
        let (_, version) = self.0.iter().find(|(n, _)| n == name)?;
        Some(version.split_once(':').map_or(version, |(_, v)| v))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    Arch,
    Fedora,
    Debian,
    Other,
}

/// From `ID`, then `ID_LIKE`, in `/etc/os-release`.
pub(crate) fn family(root: &Root) -> Family {
    let text = read_text(&root.path("etc/os-release")).unwrap_or_default();
    let value = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
            .trim_matches(['"', '\''])
    };
    value("ID")
        .split_whitespace()
        .chain(value("ID_LIKE").split_whitespace())
        .find_map(|id| match id {
            "arch" => Some(Family::Arch),
            "fedora" => Some(Family::Fedora),
            "debian" | "ubuntu" => Some(Family::Debian),
            _ => None,
        })
        .unwrap_or(Family::Other)
}

/// Release and pkgbase end up inside a command the user may paste: letters,
/// digits and `._+-~` only, and no `-` first that a program takes as an option.
fn safe(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-~".contains(c))
}

/// The pacman package with the headers of the running kernel, on Arch and
/// its kin. `None` when it cannot be named safely.
pub(crate) fn headers_package(root: &Root, release: &str) -> Option<String> {
    if family(root) != Family::Arch {
        return None;
    }
    read_text(&root.path(&format!("usr/lib/modules/{release}/pkgbase")))
        .filter(|p| safe(p))
        .map(|p| format!("{p}-headers"))
}

/// How to get the headers for the running kernel.
pub(crate) fn headers_fix(root: &Root, release: &str) -> String {
    let command = match family(root) {
        Family::Arch => {
            let install = headers_package(root, release).map(|p| format!("sudo pacman -S {p}"));
            // Without dkms there is nothing to build yet: the driver brings it.
            if Packages::read(root).is_some_and(|p| !p.has("dkms")) {
                return install.unwrap_or_else(|| {
                    "install the kernel headers package that matches your running kernel".into()
                });
            }
            install
        }
        Family::Fedora => safe(release).then(|| format!("sudo dnf install kernel-devel-{release}")),
        Family::Debian => {
            safe(release).then(|| format!("sudo apt install linux-headers-{release}"))
        }
        Family::Other => None,
    };
    match command {
        Some(install) => format!("{install} && sudo dkms autoinstall"),
        None => "install the kernel headers package that matches your running kernel, \
                 then run dkms autoinstall as root"
            .into(),
    }
}
