use crate::commands::{CmdResult, CommandError};
use crate::{https, sapconfig};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek},
    path::Path,
    time::Duration,
};
use url::Url;
use uuid::Uuid;

pub struct Package {
    url: Url,
    extension: &'static str,
}

impl Package {
    pub fn parse(input: &str) -> CmdResult<Self> {
        let invalid = || {
            CommandError::InvalidInput("请输入 EXE、MSI 或 ZIP 安装包的 HTTPS 直达地址。".into())
        };
        let url = https::parse_url(input).ok_or_else(invalid)?;
        let extension = match Path::new(url.path())
            .extension()
            .and_then(|value| value.to_str())
        {
            Some(value) if value.eq_ignore_ascii_case("exe") => "exe",
            Some(value) if value.eq_ignore_ascii_case("msi") => "msi",
            Some(value) if value.eq_ignore_ascii_case("zip") => "zip",
            _ => return Err(invalid()),
        };
        Ok(Self { url, extension })
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    pub fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    pub fn extension(&self) -> &'static str {
        self.extension
    }

    pub fn download(&self, destination: &Path) -> CmdResult<()> {
        self.save(destination, |file| {
            https::download_to(
                &self.url,
                4 * 1024 * 1024 * 1024,
                Duration::from_secs(1800),
                file,
            )
        })
    }

    fn save(
        &self,
        destination: &Path,
        fetch: impl FnOnce(&mut File) -> CmdResult<()>,
    ) -> CmdResult<()> {
        if !destination
            .extension()
            .is_some_and(|value| value.eq_ignore_ascii_case(self.extension))
        {
            return Err(CommandError::InvalidInput(format!(
                "文件扩展名须为 .{}。",
                self.extension
            )));
        }
        if destination.try_exists()? {
            return Err(CommandError::InvalidInput(
                "同名文件已存在。请选择其他文件名。".into(),
            ));
        }
        let temporary = destination.with_file_name(format!(".sap-gui-{}.part", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let result = (|| {
            fetch(&mut file)?;
            check_header(&mut file, self.extension)?;
            file.sync_all()?;
            Ok::<_, CommandError>(())
        })();
        drop(file);
        let result = result.and_then(|()| {
            // Preserve Windows' downloaded-file warning on file systems that support it.
            let mut zone = temporary.as_os_str().to_owned();
            zone.push(":Zone.Identifier");
            let _ = std::fs::write(Path::new(&zone), b"[ZoneTransfer]\r\nZoneId=3\r\n");
            // Preserve an existing destination even if another process creates it during download.
            sapconfig::publish_new(&temporary, destination)?;
            Ok(())
        });
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }
}

fn check_header(file: &mut File, extension: &str) -> CmdResult<()> {
    // Detect login pages or other unexpected responses before exposing a runnable file.
    let signature: &[u8] = match extension {
        "exe" => b"MZ",
        "msi" => b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1",
        "zip" => b"PK\x03\x04",
        _ => unreachable!("validated package extension"),
    };
    let mut header = [0; 8];
    file.rewind()?;
    let count = file.read(&mut header)?;
    if !header[..count].starts_with(signature) {
        return Err(CommandError::InvalidInput(
            "下载响应与安装包格式不符。请检查下载地址。".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn uses_https_direct_package_urls() {
        let package = Package::parse(" https://sap.example.invalid/client/SAP-GUI.MSI ").unwrap();
        assert_eq!(package.extension(), "msi");
        assert_eq!(package.origin(), "https://sap.example.invalid");
        for url in [
            "http://sap.example.invalid/SAP-GUI.exe",
            "https://sap.example.invalid/download.html",
            "https://sap.example.invalid/SAP-GUI.exe#fragment",
            "https://user@sap.example.invalid/SAP-GUI.exe",
        ] {
            assert!(Package::parse(url).is_err(), "accepted {url}");
        }
    }

    #[test]
    fn download_publishes_only_complete_packages_and_preserves_existing_files() {
        let package = Package::parse("https://sap.example.invalid/client/SAP-GUI.exe").unwrap();
        let directory = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("sap-gui-test-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let destination = directory.join("SAP-GUI.exe");
        let result = (|| -> CmdResult<()> {
            assert!(package
                .save(&destination, |file| {
                    file.write_all(b"MZ partial")?;
                    Err(CommandError::External("simulated disconnect".into()))
                })
                .is_err());
            assert!(package
                .save(&destination, |file| Ok(file.write_all(b"<html>")?))
                .is_err());
            assert_eq!(std::fs::read_dir(&directory)?.count(), 0);
            package.save(&destination, |file| Ok(file.write_all(b"MZ test fixture")?))?;
            assert!(package
                .save(&destination, |_| panic!("must preserve existing file"))
                .is_err());
            assert_eq!(std::fs::read(&destination)?, b"MZ test fixture");
            assert_eq!(std::fs::read_dir(&directory)?.count(), 1);
            Ok(())
        })();
        if destination.exists() {
            std::fs::remove_file(destination).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
        result.unwrap();
    }
}
