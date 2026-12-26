//! Cross-OS Mono C API bindings (`mono-2.0-bdwgc.dll` on Windows/Proton, `libmonobdwgc-2.0.dylib` on macOS).

#![allow(dead_code)]

use core::ffi::{c_char, c_int, c_void, CStr};

pub type MonoDomain = c_void;
pub type MonoAssembly = c_void;
pub type MonoImage = c_void;
pub type MonoClass = c_void;
pub type MonoClassField = c_void;
pub type MonoMethod = c_void;
pub type MonoMethodSignature = c_void;
pub type MonoType = c_void;
pub type MonoObject = c_void;
pub type MonoString = c_void;

pub const MONO_TYPE_BOOLEAN: c_int = 0x02;
pub const MONO_TYPE_STRING: c_int = 0x0e;

type FnGetRootDomain = unsafe extern "C" fn() -> *mut MonoDomain;
type FnDomainGet = unsafe extern "C" fn() -> *mut MonoDomain;
type FnThreadAttach = unsafe extern "C" fn(*mut MonoDomain) -> *mut c_void;
type FnAssemblyForeach =
    unsafe extern "C" fn(unsafe extern "C" fn(*mut MonoAssembly, *mut c_void), *mut c_void);
type FnAssemblyGetImage = unsafe extern "C" fn(*mut MonoAssembly) -> *mut MonoImage;
type FnClassFromName =
    unsafe extern "C" fn(*mut MonoImage, *const c_char, *const c_char) -> *mut MonoClass;
type FnClassGetMethods =
    unsafe extern "C" fn(*mut MonoClass, *mut *mut c_void) -> *mut MonoMethod;
type FnClassGetMethodFromName =
    unsafe extern "C" fn(*mut MonoClass, *const c_char, c_int) -> *mut MonoMethod;
type FnClassGetFieldFromName =
    unsafe extern "C" fn(*mut MonoClass, *const c_char) -> *mut MonoClassField;
type FnFieldGetOffset = unsafe extern "C" fn(*mut MonoClassField) -> u32;
type FnObjectGetClass = unsafe extern "C" fn(*mut MonoObject) -> *mut MonoClass;
type FnMethodGetName = unsafe extern "C" fn(*mut MonoMethod) -> *const c_char;
type FnMethodSignature = unsafe extern "C" fn(*mut MonoMethod) -> *mut MonoMethodSignature;
type FnSignatureGetParamCount = unsafe extern "C" fn(*mut MonoMethodSignature) -> u32;
type FnSignatureGetParams =
    unsafe extern "C" fn(*mut MonoMethodSignature, *mut *mut c_void) -> *mut MonoType;
type FnTypeGetType = unsafe extern "C" fn(*mut MonoType) -> c_int;
type FnCompileMethod = unsafe extern "C" fn(*mut MonoMethod) -> *mut c_void;
type FnRuntimeInvoke = unsafe extern "C" fn(
    *mut MonoMethod,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut MonoObject,
) -> *mut MonoObject;
type FnStringNewUtf16 =
    unsafe extern "C" fn(*mut MonoDomain, *const u16, i32) -> *mut MonoString;
type FnStringChars = unsafe extern "C" fn(*mut MonoString) -> *const u16;
type FnStringLength = unsafe extern "C" fn(*mut MonoString) -> i32;
type FnGcHandleNew = unsafe extern "C" fn(*mut MonoObject, i32) -> usize;
type FnGcHandleNewWeakref = unsafe extern "C" fn(*mut MonoObject, i32) -> usize;
type FnGcHandleGetTarget = unsafe extern "C" fn(usize) -> *mut MonoObject;
type FnGcHandleFree = unsafe extern "C" fn(usize);
type FnObjectNew = unsafe extern "C" fn(*mut MonoDomain, *mut MonoClass) -> *mut MonoObject;
type FnObjectUnbox = unsafe extern "C" fn(*mut MonoObject) -> *mut c_void;
type FnArrayNew = unsafe extern "C" fn(*mut MonoDomain, *mut MonoClass, usize) -> *mut MonoObject;
type FnArrayLength = unsafe extern "C" fn(*mut MonoObject) -> usize;
type FnArrayAddrWithSize = unsafe extern "C" fn(*mut MonoObject, c_int, usize) -> *mut c_void;
type FnClassGetType = unsafe extern "C" fn(*mut MonoClass) -> *mut MonoType;
type FnTypeGetObject = unsafe extern "C" fn(*mut MonoDomain, *mut MonoType) -> *mut MonoObject;
type FnClassFromMonoType = unsafe extern "C" fn(*mut MonoType) -> *mut MonoClass;
type FnClassIsAssignableFrom = unsafe extern "C" fn(*mut MonoClass, *mut MonoClass) -> c_int;
type FnClassGetName = unsafe extern "C" fn(*mut MonoClass) -> *const c_char;
type FnClassGetElementClass = unsafe extern "C" fn(*mut MonoClass) -> *mut MonoClass;
type FnClassArrayElementSize = unsafe extern "C" fn(*mut MonoClass) -> i32;

#[derive(Clone, Copy)]
pub struct MonoApi {
    pub get_root_domain: FnGetRootDomain,
    pub domain_get: FnDomainGet,
    pub thread_attach: FnThreadAttach,
    pub assembly_foreach: FnAssemblyForeach,
    pub assembly_get_image: FnAssemblyGetImage,
    pub class_from_name: FnClassFromName,
    pub class_get_methods: FnClassGetMethods,
    pub class_get_method_from_name: FnClassGetMethodFromName,
    pub class_get_field_from_name: FnClassGetFieldFromName,
    pub field_get_offset: FnFieldGetOffset,
    pub object_get_class: FnObjectGetClass,
    pub method_get_name: FnMethodGetName,
    pub method_signature: FnMethodSignature,
    pub signature_get_param_count: FnSignatureGetParamCount,
    pub signature_get_params: FnSignatureGetParams,
    pub type_get_type: FnTypeGetType,
    pub compile_method: FnCompileMethod,
    pub runtime_invoke: FnRuntimeInvoke,
    pub string_new_utf16: FnStringNewUtf16,
    pub string_chars: FnStringChars,
    pub string_length: FnStringLength,
    pub gchandle_new: FnGcHandleNew,
    pub gchandle_new_weakref: Option<FnGcHandleNewWeakref>,
    pub gchandle_get_target: FnGcHandleGetTarget,
    pub gchandle_free: FnGcHandleFree,
    pub object_new: Option<FnObjectNew>,
    pub object_unbox: Option<FnObjectUnbox>,
    pub array_new: Option<FnArrayNew>,
    pub array_length: Option<FnArrayLength>,
    pub array_addr_with_size: Option<FnArrayAddrWithSize>,
    pub class_get_type: Option<FnClassGetType>,
    pub type_get_object: Option<FnTypeGetObject>,
    pub class_from_mono_type: Option<FnClassFromMonoType>,
    pub class_is_assignable_from: Option<FnClassIsAssignableFrom>,
    pub class_get_name: Option<FnClassGetName>,
    pub class_get_element_class: Option<FnClassGetElementClass>,
    pub class_array_element_size: Option<FnClassArrayElementSize>,
}

#[cfg(windows)]
unsafe fn load_handle() -> *mut c_void {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    for name in [
        b"mono-2.0-bdwgc.dll\0".as_slice(),
        b"mono-2.0-sgen.dll\0".as_slice(),
        b"mono.dll\0".as_slice(),
    ] {
        let h = GetModuleHandleA(name.as_ptr());
        if !h.is_null() {
            return h;
        }
    }
    core::ptr::null_mut()
}

#[cfg(windows)]
unsafe fn get_sym<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    let p = GetProcAddress(handle, name.as_ptr())?;
    Some(core::mem::transmute_copy(&p))
}

#[cfg(target_os = "macos")]
unsafe fn load_handle() -> *mut c_void {
    // RTLD_DEFAULT searches all loaded images (including libmonobdwgc-2.0.dylib once Unity loads it)
    let probe = libc::dlsym(libc::RTLD_DEFAULT, b"mono_get_root_domain\0".as_ptr() as *const c_char);
    if !probe.is_null() {
        return libc::RTLD_DEFAULT;
    }
    core::ptr::null_mut()
}

#[cfg(target_os = "macos")]
unsafe fn get_sym<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    let p = libc::dlsym(handle, name.as_ptr() as *const c_char);
    if p.is_null() {
        return None;
    }
    Some(core::mem::transmute_copy(&p))
}

impl MonoApi {
    pub unsafe fn try_load() -> Option<Self> {
        let h = load_handle();
        if h.is_null() {
            return None;
        }
        Some(MonoApi {
            get_root_domain: get_sym(h, b"mono_get_root_domain\0")?,
            domain_get: get_sym(h, b"mono_domain_get\0")?,
            thread_attach: get_sym(h, b"mono_thread_attach\0")?,
            assembly_foreach: get_sym(h, b"mono_assembly_foreach\0")?,
            assembly_get_image: get_sym(h, b"mono_assembly_get_image\0")?,
            class_from_name: get_sym(h, b"mono_class_from_name\0")?,
            class_get_methods: get_sym(h, b"mono_class_get_methods\0")?,
            class_get_method_from_name: get_sym(h, b"mono_class_get_method_from_name\0")?,
            class_get_field_from_name: get_sym(h, b"mono_class_get_field_from_name\0")?,
            field_get_offset: get_sym(h, b"mono_field_get_offset\0")?,
            object_get_class: get_sym(h, b"mono_object_get_class\0")?,
            method_get_name: get_sym(h, b"mono_method_get_name\0")?,
            method_signature: get_sym(h, b"mono_method_signature\0")?,
            signature_get_param_count: get_sym(h, b"mono_signature_get_param_count\0")?,
            signature_get_params: get_sym(h, b"mono_signature_get_params\0")?,
            type_get_type: get_sym(h, b"mono_type_get_type\0")?,
            compile_method: get_sym(h, b"mono_compile_method\0")?,
            runtime_invoke: get_sym(h, b"mono_runtime_invoke\0")?,
            string_new_utf16: get_sym(h, b"mono_string_new_utf16\0")?,
            string_chars: get_sym(h, b"mono_string_chars\0")?,
            string_length: get_sym(h, b"mono_string_length\0")?,
            // Prefer 64-bit MonoGCHandle *_v2 exports (required on Unity 6000 x64 where handles live > 4GB)
            gchandle_new: get_sym(h, b"mono_gchandle_new_v2\0")
                .or_else(|| get_sym(h, b"mono_gchandle_new\0"))?,
            gchandle_new_weakref: get_sym(h, b"mono_gchandle_new_weakref_v2\0")
                .or_else(|| get_sym(h, b"mono_gchandle_new_weakref\0")),
            gchandle_get_target: get_sym(h, b"mono_gchandle_get_target_v2\0")
                .or_else(|| get_sym(h, b"mono_gchandle_get_target\0"))?,
            gchandle_free: get_sym(h, b"mono_gchandle_free_v2\0")
                .or_else(|| get_sym(h, b"mono_gchandle_free\0"))?,
            object_new: get_sym(h, b"mono_object_new\0"),
            object_unbox: get_sym(h, b"mono_object_unbox\0"),
            array_new: get_sym(h, b"mono_array_new\0"),
            array_length: get_sym(h, b"mono_array_length\0"),
            array_addr_with_size: get_sym(h, b"mono_array_addr_with_size\0"),
            class_get_type: get_sym(h, b"mono_class_get_type\0"),
            type_get_object: get_sym(h, b"mono_type_get_object\0"),
            class_from_mono_type: get_sym(h, b"mono_class_from_mono_type\0"),
            class_is_assignable_from: get_sym(h, b"mono_class_is_assignable_from\0"),
            class_get_name: get_sym(h, b"mono_class_get_name\0"),
            class_get_element_class: get_sym(h, b"mono_class_get_element_class\0"),
            class_array_element_size: get_sym(h, b"mono_class_array_element_size\0"),
        })
    }

    pub unsafe fn domain(&self) -> *mut MonoDomain {
        let d = (self.domain_get)();
        if !d.is_null() { d } else { (self.get_root_domain)() }
    }

    pub unsafe fn find_class(&self, ns: &CStr, name: &CStr) -> *mut MonoClass {
        struct Search<'a> {
            api: &'a MonoApi,
            ns: *const c_char,
            name: *const c_char,
            found: *mut MonoClass,
        }
        unsafe extern "C" fn cb(asm: *mut MonoAssembly, user_data: *mut c_void) {
            let st = &mut *(user_data as *mut Search);
            if !st.found.is_null() || asm.is_null() {
                return;
            }
            let img = (st.api.assembly_get_image)(asm);
            if img.is_null() {
                return;
            }
            let cls = (st.api.class_from_name)(img, st.ns, st.name);
            if !cls.is_null() {
                st.found = cls;
            }
        }
        let mut st = Search {
            api: self,
            ns: ns.as_ptr(),
            name: name.as_ptr(),
            found: core::ptr::null_mut(),
        };
        (self.assembly_foreach)(cb, &mut st as *mut Search as *mut c_void);
        st.found
    }

    pub unsafe fn field_offset(&self, cls: *mut MonoClass, name: &CStr) -> Option<usize> {
        if cls.is_null() {
            return None;
        }
        let f = (self.class_get_field_from_name)(cls, name.as_ptr());
        if f.is_null() {
            return None;
        }
        let off = (self.field_get_offset)(f) as usize;
        if off > 0 { Some(off) } else { None }
    }

    pub unsafe fn str_slice<'a>(&self, s: *mut MonoString) -> &'a [u16] {
        if s.is_null() {
            return &[];
        }
        let len = (self.string_length)(s);
        if len <= 0 {
            return &[];
        }
        let ptr = (self.string_chars)(s);
        if ptr.is_null() {
            return &[];
        }
        core::slice::from_raw_parts(ptr, len as usize)
    }

    pub unsafe fn new_string_u16(&self, s: &[u16]) -> *mut MonoString {
        let dom = self.domain();
        if dom.is_null() {
            return core::ptr::null_mut();
        }
        (self.string_new_utf16)(dom, s.as_ptr(), s.len() as i32)
    }

    pub unsafe fn new_string_utf8(&self, s: &str) -> *mut MonoString {
        let u16s: Vec<u16> = s.encode_utf16().collect();
        self.new_string_u16(&u16s)
    }

    pub unsafe fn invoke_no_args(&self, method: *mut MonoMethod, obj: *mut MonoObject) -> *mut MonoObject {
        if method.is_null() {
            return core::ptr::null_mut();
        }
        let mut exc: *mut MonoObject = core::ptr::null_mut();
        let res = (self.runtime_invoke)(method, obj, core::ptr::null_mut(), &mut exc);
        if !exc.is_null() { core::ptr::null_mut() } else { res }
    }
}
