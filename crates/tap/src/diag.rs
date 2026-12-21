//! The XAML diagnostics COM interfaces (`xamlom.h`), as far as we use them.

#![allow(non_snake_case)]

use std::ffi::c_void;

use windows::{
    Win32::Foundation::HWND,
    core::{BSTR, HRESULT, IInspectable, IUnknown, IUnknown_Vtbl, Interface, Result, interface},
};

/// Identifies an element for as long as the diagnostics hold it.
pub type InstanceHandle = u64;

pub const ADD: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceInfo {
    file_name: *const u16,
    line: u32,
    column: u32,
    position: u32,
    hash: *const u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParentChildRelation {
    pub parent: InstanceHandle,
    pub child: InstanceHandle,
    pub index: u32,
}

/// The raw struct of `OnVisualTreeChange`. The callback owns the strings: see [`Element`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VisualElement {
    handle: InstanceHandle,
    source: SourceInfo,
    class: *const u16,
    name: *const u16,
    children: u32,
}

pub struct Element {
    pub handle: InstanceHandle,
    pub class: BSTR,
    pub name: BSTR,
}

impl Element {
    /// # Safety
    /// `raw` must come from `OnVisualTreeChange` and be taken only once.
    pub unsafe fn take(raw: VisualElement) -> Self {
        unsafe {
            drop(BSTR::from_raw(raw.source.file_name));
            drop(BSTR::from_raw(raw.source.hash));
            Self {
                handle: raw.handle,
                class: BSTR::from_raw(raw.class),
                name: BSTR::from_raw(raw.name),
            }
        }
    }
}

#[interface("AA7A8931-80E4-4FEC-8F3B-553F87B4966E")]
pub unsafe trait IVisualTreeServiceCallback: IUnknown {
    fn OnVisualTreeChange(
        &self,
        relation: ParentChildRelation,
        element: VisualElement,
        mutation: i32,
    ) -> HRESULT;
}

/// Implementing this one, not just the first, makes the diagnostics cover every UI thread.
#[interface("BAD9EB88-AE77-4397-B948-5FA2DB0A19EA")]
pub unsafe trait IVisualTreeServiceCallback2: IVisualTreeServiceCallback {
    fn OnElementStateChanged(
        &self,
        element: InstanceHandle,
        state: i32,
        context: *const u16,
    ) -> HRESULT;
}

/// Has more methods after these.
#[interface("A593B11A-D17F-48BB-8F66-83910731C8A5")]
pub unsafe trait IVisualTreeService: IUnknown {
    pub fn AdviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
    pub fn UnadviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
}

/// Has more methods after these.
#[interface("18C9E2B6-3F43-4116-9F2B-FF935D7770D2")]
pub unsafe trait IXamlDiagnostics: IUnknown {
    fn GetDispatcher(&self, dispatcher: *mut *mut c_void) -> HRESULT;
    fn GetUiLayer(&self, layer: *mut *mut c_void) -> HRESULT;
    fn GetApplication(&self, application: *mut *mut c_void) -> HRESULT;
    fn GetIInspectableFromHandle(
        &self,
        handle: InstanceHandle,
        instance: *mut *mut c_void,
    ) -> HRESULT;
}

impl IXamlDiagnostics {
    pub fn element<T: Interface>(&self, handle: InstanceHandle) -> Result<T> {
        let mut raw = std::ptr::null_mut();
        unsafe {
            self.GetIInspectableFromHandle(handle, &mut raw).ok()?;
            IInspectable::from_raw(raw).cast()
        }
    }
}

/// Undocumented, implemented by the same object. The diagnostics keep a reference to every element
/// they ever reported until it is removed, which never happens for trees discarded as a whole;
/// `UnregisterInstance` drops it. Known from Windhawk's taskbar styler.
#[interface("735941A2-3EE3-495A-8DA9-972627003075")]
pub unsafe trait IXamlDiagnosticsTestHooks: IUnknown {
    pub fn UnregisterInstance(&self, handle: InstanceHandle) -> HRESULT;
}

#[interface("3CBCF1BF-2F76-4E9C-96AB-E84B37972554")]
pub unsafe trait IDesktopWindowXamlSourceNative: IUnknown {
    fn AttachToWindow(&self, parent: HWND) -> HRESULT;
    pub fn WindowHandle(&self, window: *mut HWND) -> HRESULT;
}
