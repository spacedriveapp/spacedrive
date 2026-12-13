#![cfg(target_os = "windows")]

use file_opening::{FileOpener, OpenResult, OpenWithApp, ShortcutTarget};
use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// Thread-local COM initialization
thread_local! {
	static COM_INITIALIZED: std::cell::RefCell<bool> = std::cell::RefCell::new(false);
}

fn ensure_com_initialized() {
	COM_INITIALIZED.with(|initialized| {
		if !*initialized.borrow() {
			unsafe {
				let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
			}
			*initialized.borrow_mut() = true;
		}
	});
}

fn is_lnk_path(path: &Path) -> bool {
	path.extension()
		.and_then(|e| e.to_str())
		.is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

fn is_executable_path(path: &Path) -> bool {
	path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
		e.eq_ignore_ascii_case("exe")
			|| e.eq_ignore_ascii_case("bat")
			|| e.eq_ignore_ascii_case("cmd")
			|| e.eq_ignore_ascii_case("com")
			|| e.eq_ignore_ascii_case("msc")
	})
}

/// The null-terminated UTF-16 path a Windows API takes.
///
/// Going through `to_string_lossy` would replace characters a Windows path can
/// hold but UTF-8 cannot, and COM would then load or open the wrong file.
fn wide_path(path: &Path) -> Vec<u16> {
	let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
	wide.push(0);
	wide
}

/// Resolve a `.lnk` shortcut via `IShellLinkW`, following chained `.lnk` hops up to a limit.
fn resolve_single_lnk(path: &Path) -> Option<PathBuf> {
	ensure_com_initialized();

	unsafe {
		let shell_link: IShellLinkW =
			CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
		let persist_file: IPersistFile = shell_link.cast().ok()?;

		let wide_lnk = wide_path(path);
		persist_file
			.Load(PCWSTR::from_raw(wide_lnk.as_ptr()), STGM_READ)
			.ok()?;

		// Resolve without showing Windows UI dialogs when a shortcut target is missing.
		let _ = shell_link.Resolve(HWND::default(), SLR_NO_UI.0 as u32);

		// Long targets exceed MAX_PATH, and GetPath truncates into the buffer
		// instead of failing, which would resolve to a different file.
		let mut buf = vec![0u16; 32768];
		shell_link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
		let len = buf.iter().position(|&ch| ch == 0).unwrap_or(buf.len());
		if len == 0 {
			return None;
		}

		Some(PathBuf::from(OsString::from_wide(&buf[..len])))
	}
}

fn resolve_lnk_target(path: &Path) -> Option<PathBuf> {
	if !is_lnk_path(path) {
		return None;
	}

	let mut current = path.to_path_buf();
	let mut seen = HashSet::new();

	for _ in 0..8 {
		if !seen.insert(current.to_string_lossy().to_ascii_lowercase()) {
			return None;
		}
		if !is_lnk_path(&current) {
			return Some(current);
		}
		let next = resolve_single_lnk(&current)?;
		current = next;
	}

	(!is_lnk_path(&current)).then_some(current)
}

fn shell_execute_open(path: &Path) -> OpenResult {
	let wide = wide_path(path);

	unsafe {
		let result = ShellExecuteW(
			None,
			w!("open"),
			PCWSTR::from_raw(wide.as_ptr()),
			None,
			None,
			SW_SHOWNORMAL,
		);

		if result.0 as isize > 32 {
			OpenResult::Success
		} else {
			OpenResult::PlatformError {
				message: format!("ShellExecute failed with code {}", result.0 as isize),
			}
		}
	}
}

pub struct WindowsFileOpener;

impl FileOpener for WindowsFileOpener {
	fn get_apps_for_file(&self, path: &Path) -> std::result::Result<Vec<OpenWithApp>, String> {
		ensure_com_initialized();

		let resolved_storage;
		let target_path = if is_lnk_path(path) {
			let Some(target) = resolve_lnk_target(path) else {
				return Ok(vec![]);
			};
			if !target.exists() || target.is_dir() {
				return Ok(vec![]);
			}
			resolved_storage = target;
			resolved_storage.as_path()
		} else {
			path
		};

		let ext = target_path
			.extension()
			.and_then(|e| e.to_str())
			.map(|e| format!(".{}", e))
			.unwrap_or_default();

		if ext.is_empty() {
			return Ok(vec![]);
		}

		list_apps_for_extension(&ext)
	}

	fn resolve_shortcut(&self, path: &Path) -> std::result::Result<Option<ShortcutTarget>, String> {
		if !is_lnk_path(path) {
			return Ok(None);
		}
		let Some(target) = resolve_lnk_target(path) else {
			return Ok(None);
		};
		if !target.exists() {
			return Ok(None);
		}
		let is_dir = target.is_dir();
		Ok(Some(ShortcutTarget {
			path: target,
			is_dir,
		}))
	}

	fn open_with_default(&self, path: &Path) -> std::result::Result<OpenResult, String> {
		ensure_com_initialized();

		if !path.exists() {
			return Ok(OpenResult::FileNotFound {
				path: path.display().to_string(),
			});
		}

		if is_lnk_path(path) {
			if let Some(target) = resolve_lnk_target(path) {
				if !target.exists() {
					return Ok(OpenResult::FileNotFound {
						path: target.display().to_string(),
					});
				}
				// Execute the .lnk directly for executables so its working dir and arguments
				// stay intact; otherwise open the resolved target path directly.
				if is_executable_path(&target) {
					return Ok(shell_execute_open(path));
				}
				return Ok(shell_execute_open(&target));
			}
		}

		Ok(shell_execute_open(path))
	}

	fn open_with_app(&self, path: &Path, app_id: &str) -> std::result::Result<OpenResult, String> {
		ensure_com_initialized();

		let resolved_storage;
		let target_path = if is_lnk_path(path) {
			let Some(target) = resolve_lnk_target(path) else {
				return Ok(OpenResult::PlatformError {
					message: format!("Could not resolve shortcut target: {}", path.display()),
				});
			};
			if !target.exists() {
				return Ok(OpenResult::FileNotFound {
					path: target.display().to_string(),
				});
			}
			resolved_storage = target;
			resolved_storage.as_path()
		} else {
			path
		};

		let ext = target_path
			.extension()
			.and_then(|e| e.to_str())
			.map(|e| format!(".{}", e))
			.unwrap_or_default();

		if ext.is_empty() {
			return Ok(OpenResult::PlatformError {
				message: "File has no extension".to_string(),
			});
		}

		// Find handler by app_id (which is the app name on Windows)
		unsafe {
			let handlers =
				SHAssocEnumHandlers(&HSTRING::from(ext.as_str()), ASSOC_FILTER_RECOMMENDED)
					.map_err(|e| e.to_string())?;

			loop {
				let mut handler_array: [Option<IAssocHandler>; 1] = [None];
				let mut fetched = 0u32;

				if handlers
					.Next(&mut handler_array, Some(&mut fetched))
					.is_err() || fetched == 0
				{
					break;
				}

				if let Some(handler) = &handler_array[0] {
					let name = handler
						.GetName()
						.map_err(|e| e.to_string())?
						.to_string()
						.map_err(|e| e.to_string())?;

					if name == app_id {
						// Create shell item from resolved target path
						let wide = wide_path(target_path);

						let shell_item: IShellItem =
							SHCreateItemFromParsingName(PCWSTR::from_raw(wide.as_ptr()), None)
								.map_err(|e| e.to_string())?;

						let data_object: IDataObject = shell_item
							.BindToHandler(None, &BHID_DataObject)
							.map_err(|e| e.to_string())?;

						handler.Invoke(&data_object).map_err(|e| e.to_string())?;

						return Ok(OpenResult::Success);
					}
				}
			}

			Ok(OpenResult::AppNotFound {
				app_id: app_id.to_string(),
			})
		}
	}
}

fn list_apps_for_extension(ext: &str) -> std::result::Result<Vec<OpenWithApp>, String> {
	unsafe {
		let handlers = SHAssocEnumHandlers(&HSTRING::from(ext), ASSOC_FILTER_RECOMMENDED)
			.map_err(|e| e.to_string())?;

		let mut apps = Vec::new();

		loop {
			let mut handler_array: [Option<IAssocHandler>; 1] = [None];
			let mut fetched = 0u32;

			if handlers
				.Next(&mut handler_array, Some(&mut fetched))
				.is_err() || fetched == 0
			{
				break;
			}

			if let Some(handler) = &handler_array[0] {
				let name = handler
					.GetName()
					.map_err(|e| e.to_string())?
					.to_string()
					.map_err(|e| e.to_string())?;

				apps.push(OpenWithApp {
					id: name.clone(),
					name,
					icon: None,
				});
			}
		}

		apps.sort_by(|a, b| a.name.cmp(&b.name));
		Ok(apps)
	}
}
