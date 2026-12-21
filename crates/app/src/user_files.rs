//! Access to files in the user's own folders: the config and the log.
//!
//! deskgrid runs elevated, but any program of the user can put links into these folders, and have
//! us write or delete through them where it can't itself. So everything there is done with the
//! rights that the user has without elevation, and then Windows sees to it.

use std::{cell::Cell, io, path::PathBuf, process, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::ConvertStringSidToSidW, CreateRestrictedToken, DuplicateTokenEx,
            GetTokenInformation, LUA_TOKEN, PSID, SID_AND_ATTRIBUTES, SecurityImpersonation,
            SetTokenInformation, TOKEN_ACCESS_MASK, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
            TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_QUERY,
            TOKEN_TYPE, TOKEN_USER, TokenImpersonation, TokenIntegrityLevel, TokenOwner,
            TokenPrimary, TokenUser,
        },
        System::{
            SystemServices::SE_GROUP_INTEGRITY,
            Threading::{GetCurrentProcess, OpenProcessToken, SetThreadToken},
        },
        UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData},
    },
    core::{Result, w},
};

use crate::system;

/// For the log and the like. Doesn't have to exist.
pub fn local() -> io::Result<PathBuf> {
    Ok(system::known_folder(&FOLDERID_LocalAppData)?.join("deskgrid"))
}

/// For the config. Doesn't have to exist.
pub fn roaming() -> io::Result<PathBuf> {
    Ok(system::known_folder(&FOLDERID_RoamingAppData)?.join("deskgrid"))
}

struct Token(HANDLE);

// Kernel handles can be used from any thread.
unsafe impl Send for Token {}
unsafe impl Sync for Token {}

impl Drop for Token {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Runs `f` with the rights that the user has without elevation. Doesn't run it at all if that
/// can't be had. Files opened in it stay usable.
pub fn as_user<T>(f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    /// `None` if this process isn't elevated.
    static TOKEN: OnceLock<Result<Option<Token>>> = OnceLock::new();
    thread_local! {
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    /// Also for a panic in `f`.
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            if unsafe { SetThreadToken(None, None) }.is_err() {
                process::abort();
            }
            ACTIVE.set(false);
        }
    }

    let token = TOKEN.get_or_init(|| {
        let impersonation = || user_token(TokenImpersonation, TOKEN_IMPERSONATE | TOKEN_QUERY);
        system::is_elevated().then(impersonation).transpose()
    });
    let token = token.as_ref().map_err(|e| {
        io::Error::other(format!("can't give up administrator rights for this: {e}"))
    })?;
    let _back = match token {
        Some(token) if !ACTIVE.get() => {
            unsafe { SetThreadToken(None, Some(token.0))? };
            ACTIVE.set(true);
            Some(Back)
        }
        _ => None,
    };
    f()
}

/// For starting a program with the rights that the user has without elevation. The handle is the
/// caller's to close.
pub fn primary_user_token() -> Result<HANDLE> {
    let token = user_token(
        TokenPrimary,
        TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
    )?;
    Ok(std::mem::ManuallyDrop::new(token).0)
}

/// Our own token without the administrator's part. The one that the user's other programs have
/// would do as well, but Windows only lets the system use that.
fn user_token(kind: TOKEN_TYPE, access: TOKEN_ACCESS_MASK) -> Result<Token> {
    unsafe {
        let mut own = HANDLE::default();
        let ours = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT;
        OpenProcessToken(GetCurrentProcess(), ours, &mut own)?;
        let own = Token(own);
        let mut limited = HANDLE::default();
        CreateRestrictedToken(own.0, LUA_TOKEN, None, None, None, &mut limited)?;
        let limited = Token(limited);

        let mut medium = PSID::default();
        ConvertStringSidToSidW(w!("S-1-16-8192"), &mut medium)?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: medium,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let size = size_of_val(&label) as u32;
        let set = SetTokenInformation(
            limited.0,
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size,
        );
        LocalFree(Some(HLOCAL(medium.0)));
        set?;

        // New files would belong to the administrators otherwise.
        let mut user = [0u64; 32];
        let size = size_of_val(&user) as u32;
        GetTokenInformation(
            limited.0,
            TokenUser,
            Some(user.as_mut_ptr().cast()),
            size,
            &mut 0,
        )?;
        let owner = TOKEN_OWNER {
            Owner: (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        };
        let size = size_of_val(&owner) as u32;
        SetTokenInformation(limited.0, TokenOwner, (&raw const owner).cast(), size)?;

        let mut token = HANDLE::default();
        DuplicateTokenEx(
            limited.0,
            access,
            None,
            SecurityImpersonation,
            kind,
            &mut token,
        )?;
        Ok(Token(token))
    }
}
