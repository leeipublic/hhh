#[cfg(hhh_online)] #[rustfmt::skip] #[path = "../online/catalog.rs"] mod online_ext;
use super::store::Product;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Entry {
    identity: String,
    product: String,
    name: String,
    category: String,
    source: String,
    reviewed: String,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub revision: u32,
    entries: Vec<Entry>,
}
impl Catalog {
    pub fn bundled() -> Self {
        serde_json::from_str(include_str!("../../../../../contracts/app-catalog.json"))
            .expect("checked catalog")
    }
    pub fn classify(&self, identity: Option<&str>, name: &str) -> Product {
        let mut matches = self
            .entries
            .iter()
            .filter(|e| Some(e.identity.as_str()) == identity);
        if let Some(entry) = matches.next()
            && matches.next().is_none()
        {
            return Product {
                name: entry.name.clone(),
                category: entry.category.clone(),
                product: Some(entry.product.clone()),
            };
        }
        Product {
            name: name.to_string(),
            category: "unknown".into(),
            product: None,
        }
    }
    #[cfg(target_os = "macos")]
    pub fn identify(&self, key: hhh_core::app_session::Execution) -> Option<String> {
        use security_framework::os::macos::code_signing::{
            Flags, GuestAttributes, SecCode, SecRequirement,
        };
        let pid = i32::try_from(key.pid).ok()?;
        let mut attrs = GuestAttributes::new();
        attrs.set_pid(pid);
        let code = SecCode::copy_guest_with_attribues(None, &attrs, Flags::NONE).ok()?;
        let mut found = None;
        for entry in &self.entries {
            let Some((team, id)) = entry
                .identity
                .strip_prefix("mac:")
                .and_then(|s| s.split_once(':'))
            else {
                continue;
            };
            let text = format!(
                r#"identifier "{id}" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "{team}""#
            );
            let requirement: SecRequirement = text.parse().ok()?;
            if code.check_validity(Flags::NONE, &requirement).is_ok()
                && found.replace(entry.identity.clone()).is_some()
            {
                return None;
            }
        }
        let app =
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        let start = crate::macos::app_observer::start_token(&app)?;
        if start == key.start { found } else { None }
    }
    #[cfg(windows)]
    pub fn identify(&self, key: hhh_core::app_session::Execution) -> Option<String> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, FILETIME},
            Storage::Packaging::Appx::GetPackageFamilyName,
            System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        };
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        // SAFETY: handle scoped to query, identity and creation time read from the same process.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid);
            if h.is_null() {
                return None;
            }
            let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
            let ok = GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d) != 0
                && GetPackageFamilyName(h, &mut n, buf.as_mut_ptr()) == 0;
            CloseHandle(h);
            if !ok || ((a.dwHighDateTime as u128) << 32 | a.dwLowDateTime as u128) != key.start {
                return None;
            }
        }
        Some(format!(
            "win:{}",
            String::from_utf16(buf.get(..(n as usize).checked_sub(1)?)?).ok()?
        ))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn identify(&self, _: hhh_core::app_session::Execution) -> Option<String> {
        None
    }
}
/// The app list a new app recording uses.
#[cfg(not(hhh_online))]
pub fn current(_: &super::store::Store) -> Catalog {
    Catalog::bundled()
}
#[cfg(hhh_online)]
pub use online_ext::current;
#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Catalog {
        serde_json::from_str(include_str!(
            "../../../../../fixtures/app-session/catalog.json"
        ))
        .unwrap()
    }
    #[test]
    fn renamed_signed_app() {
        assert_eq!(
            catalog()
                .classify(Some("mac:TEST:demo"), "renamed")
                .category,
            "ai_native"
        );
    }
    #[test]
    fn same_name_other_publisher() {
        assert_eq!(
            catalog()
                .classify(Some("mac:OTHER:demo"), "Assistant")
                .category,
            "unknown"
        );
    }
    #[test]
    fn unseen_product() {
        assert!(catalog().classify(None, "Assistant").product.is_none());
    }
}
