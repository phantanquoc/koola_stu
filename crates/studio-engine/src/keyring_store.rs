//! Kho bí mật dùng keyring của hệ điều hành (Windows Credential Manager, macOS Keychain). Chỉ có khi bật feature `keyring`
//! (app và CLI bật; test engine dùng `MemorySecretStore`).
//!
//! Windows giới hạn mỗi credential 2560 byte (UTF-16, khoảng 1280 ký tự) nên giá trị dài được chia đoạn trong suốt (xem `chunked`).
//! Tên đích của Credential Manager không phân biệt hoa thường: engine cấm tên server/khoá chỉ khác nhau ở hoa thường.

use anyhow::{Result, anyhow};

use crate::SecretStore;
use crate::chunked::{self, RawSecrets};

/// Tên dịch vụ chung với API key của app (khác tên tài khoản).
const SERVICE: &str = "agent-studio";

/// `SecretStore` trên keyring: dịch vụ `agent-studio`, tên người dùng = tên tài khoản (`mcp/...`).
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringSecretStore;

fn entry(account: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, account).map_err(|e| anyhow!("không mở được keyring: {e}"))
}

/// Một credential thô, chưa chia đoạn.
struct KeyringRaw;

impl RawSecrets for KeyringRaw {
    fn get_raw(&self, account: &str) -> Result<Option<String>> {
        match entry(account)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(anyhow!("không đọc được keyring: {e}")),
        }
    }

    fn set_raw(&self, account: &str, value: &str) -> Result<()> {
        entry(account)?.set_password(value).map_err(|e| anyhow!("không ghi được keyring: {e}"))
    }

    fn delete_raw(&self, account: &str) -> Result<()> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(anyhow!("không xoá được keyring: {e}")),
        }
    }
}

impl SecretStore for KeyringSecretStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        chunked::get(&KeyringRaw, account)
    }

    fn set(&self, account: &str, value: &str) -> Result<()> {
        chunked::set(&KeyringRaw, account, value)
    }

    fn delete(&self, account: &str) -> Result<()> {
        chunked::delete(&KeyringRaw, account)
    }
}
