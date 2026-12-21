//! Windows' own dialogs, and messages to the console that started us, if any.

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Console::{ATTACH_PARENT_PROCESS, AttachConsole},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0,
                TD_ERROR_ICON, TDCBF_CANCEL_BUTTON, TDCBF_CLOSE_BUTTON,
                TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT, TDN_CREATED,
                TaskDialogIndirect,
            },
            WindowsAndMessaging::{
                GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW,
                MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SM_CXICON, SM_CXSMICON,
                SendMessageW, SetForegroundWindow, WM_SETICON,
            },
        },
    },
    core::{BOOL, HRESULT, HSTRING, PCWSTR, Result, w},
};

/// Ids from 100, as the lower ones are those of the common buttons.
pub struct Button {
    id: i32,
    label: HSTRING,
}

impl Button {
    pub fn new(id: i32, label: &str) -> Self {
        Self {
            id: id + 100,
            label: label.into(),
        }
    }
}

/// The first icon in the resources, as the files in Explorer have it.
const ICON: PCWSTR = PCWSTR(1 as _);

/// Our icon in the title bar and the taskbar, instead of a nondescript one.
unsafe fn set_icon(window: HWND) -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetrics(metric);
            let icon = LoadImageW(Some(module.into()), ICON, IMAGE_ICON, size, size, LR_SHARED)?;
            let kind = WPARAM(kind as usize);
            SendMessageW(window, WM_SETICON, Some(kind), Some(LPARAM(icon.0 as _)));
        }
    }
    Ok(())
}

extern "system" fn created(
    window: HWND,
    event: TASKDIALOG_NOTIFICATIONS,
    _: WPARAM,
    _: LPARAM,
    _: isize,
) -> HRESULT {
    if event == TDN_CREATED {
        unsafe {
            let _ = set_icon(window);
            let _ = SetForegroundWindow(window);
        }
    }
    HRESULT(0)
}

/// Returns the id of the button, 0 if cancelled, and whether `tick` was ticked.
pub fn ask(title: &str, text: &str, buttons: &[Button], tick: Option<&str>) -> Result<(i32, bool)> {
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    let tick = tick.map(HSTRING::from);
    let buttons: Vec<TASKDIALOG_BUTTON> = buttons
        .iter()
        .map(|b| TASKDIALOG_BUTTON {
            nButtonID: b.id,
            pszButtonText: PCWSTR(b.label.as_ptr()),
        })
        .collect();
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: w!("deskgrid"),
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        pszVerificationText: tick.as_ref().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr())),
        pfCallback: Some(created),
        ..Default::default()
    };
    let (mut pressed, mut ticked) = (0, BOOL(0));
    unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut ticked))? };
    Ok(((pressed - 100).max(0), ticked.as_bool()))
}

pub fn show_error(title: &str, text: &str) {
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT,
        dwCommonButtons: TDCBF_CLOSE_BUTTON,
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_ERROR_ICON,
        },
        pszWindowTitle: w!("deskgrid"),
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        pfCallback: Some(created),
        ..Default::default()
    };
    unsafe {
        if TaskDialogIndirect(&config, None, None, None).is_err() {
            let style = MB_ICONERROR | MB_OK | MB_SETFOREGROUND;
            MessageBoxW(None, &text, &title, style);
        }
    }
}

/// To stderr. A program without a console only has one if it's redirected, or after attaching to
/// the one it was started from.
pub fn print(text: &str) {
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{text}");
}
