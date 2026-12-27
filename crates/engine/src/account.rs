//! Signing in with the account this computer already uses: Kerberos tickets on Linux, the Windows
//! account on Windows. Both come from the system's own library, so we never see a password.

#[cfg(all(unix, not(target_os = "android")))]
mod system {
    use libloading::{Library, Symbol};
    use std::{ffi::c_void, ptr::null_mut};

    #[repr(C)]
    struct Buffer {
        len: usize,
        data: *mut c_void,
    }
    #[repr(C)]
    struct Oid {
        len: u32,
        data: *const c_void,
    }
    type Import = unsafe extern "C" fn(*mut u32, *const Buffer, *const Oid, *mut *mut c_void) -> u32;
    type Init = unsafe extern "C" fn(
        *mut u32, *mut c_void, *mut *mut c_void, *mut c_void, *const Oid, u32, u32, *mut c_void, *const Buffer,
        *mut *mut Oid, *mut Buffer, *mut u32, *mut u32,
    ) -> u32;
    type ReleaseBuffer = unsafe extern "C" fn(*mut u32, *mut Buffer) -> u32;
    type ReleaseName = unsafe extern "C" fn(*mut u32, *mut *mut c_void) -> u32;
    type DeleteContext = unsafe extern "C" fn(*mut u32, *mut *mut c_void, *mut Buffer) -> u32;

    const SPNEGO: &[u8] = &[0x2b, 6, 1, 5, 5, 2];
    /// 1.2.840.113554.1.2.1.4, "service@host" names.
    const HOST_SERVICE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 1, 2, 1, 4];
    const MUTUAL: u32 = 2;

    pub struct Context {
        lib: Library,
        context: *mut c_void,
        name: *mut c_void,
    }
    // SAFETY: used by one thread at a time, which the library allows.
    unsafe impl Send for Context {}

    impl Context {
        pub fn new(host: &str) -> Result<Self, String> {
            // SAFETY: the MIT Kerberos library has no harmful start-up code, and the types above follow its header.
            unsafe {
                let lib = Library::new("libgssapi_krb5.so.2")
                    .map_err(|_| "Kerberos is not installed on this computer (libgssapi_krb5.so.2)")?;
                let mut c = Self { lib, context: null_mut(), name: null_mut() };
                let text = format!("HTTP@{host}");
                let buffer = Buffer { len: text.len(), data: text.as_ptr() as _ };
                let kind = Oid { len: HOST_SERVICE.len() as u32, data: HOST_SERVICE.as_ptr() as _ };
                let import: Symbol<Import> = c.lib.get(b"gss_import_name\0").map_err(|e| e.to_string())?;
                let mut name = null_mut();
                let code = import(&mut 0, &buffer, &kind, &mut name);
                c.name = name;
                if code >> 16 != 0 { Err("Kerberos does not accept this server's name".into()) } else { Ok(c) }
            }
        }

        pub fn step(&mut self, theirs: &[u8]) -> Result<Vec<u8>, String> {
            // SAFETY: every pointer is valid for the call; the output is copied before it is released.
            unsafe {
                let init: Symbol<Init> = self.lib.get(b"gss_init_sec_context\0").map_err(|e| e.to_string())?;
                let release: Symbol<ReleaseBuffer> =
                    self.lib.get(b"gss_release_buffer\0").map_err(|e| e.to_string())?;
                let input = Buffer { len: theirs.len(), data: theirs.as_ptr() as _ };
                let mech = Oid { len: SPNEGO.len() as u32, data: SPNEGO.as_ptr() as _ };
                let mut out = Buffer { len: 0, data: null_mut() };
                let code = init(
                    &mut 0, null_mut(), &mut self.context, self.name, &mech, MUTUAL, 0, null_mut(), &input,
                    null_mut(), &mut out, null_mut(), null_mut(),
                );
                let token = match out.data.is_null() {
                    true => Vec::new(),
                    false => std::slice::from_raw_parts(out.data as *const u8, out.len).to_vec(),
                };
                release(&mut 0, &mut out);
                // The upper half of the code holds errors.
                if code >> 16 != 0 {
                    return Err("there is no valid Kerberos ticket for this server; try kinit".into());
                }
                Ok(token)
            }
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: both handles came from this library and are released once.
            unsafe {
                if let Ok(delete) = self.lib.get::<DeleteContext>(b"gss_delete_sec_context\0") {
                    if !self.context.is_null() {
                        delete(&mut 0, &mut self.context, null_mut());
                    }
                }
                if let Ok(release) = self.lib.get::<ReleaseName>(b"gss_release_name\0") {
                    release(&mut 0, &mut self.name);
                }
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use std::{mem::zeroed, ptr::{null, null_mut}};
    use windows_sys::Win32::Security::{
        Authentication::Identity::{
            AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle,
            InitializeSecurityContextW, ISC_REQ_ALLOCATE_MEMORY, SecBuffer, SecBufferDesc, SECBUFFER_TOKEN,
            SECPKG_CRED_OUTBOUND,
        },
        Credentials::SecHandle,
    };

    pub struct Context {
        credentials: SecHandle,
        context: Option<SecHandle>,
        target: Vec<u16>,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    impl Context {
        pub fn new(host: &str) -> Result<Self, String> {
            // SAFETY: plain values and valid pointers; no sign-in data means the current account.
            unsafe {
                let (mut credentials, mut expiry) = (zeroed(), 0i64);
                let code = AcquireCredentialsHandleW(
                    null(), wide("Negotiate").as_ptr(), SECPKG_CRED_OUTBOUND, null(), null(), None, null(),
                    &mut credentials, &mut expiry,
                );
                if code < 0 {
                    return Err(format!("Windows could not use your account ({code:#x})"));
                }
                Ok(Self { credentials, context: None, target: wide(&format!("HTTP/{host}")) })
            }
        }

        pub fn step(&mut self, theirs: &[u8]) -> Result<Vec<u8>, String> {
            let buffer = |len: usize, data: *const u8| SecBuffer {
                cbBuffer: len as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: data as _,
            };
            let mut input = buffer(theirs.len(), theirs.as_ptr());
            let input = SecBufferDesc { ulVersion: 0, cBuffers: 1, pBuffers: &mut input };
            let mut output = buffer(0, null());
            let mut out = SecBufferDesc { ulVersion: 0, cBuffers: 1, pBuffers: &mut output };
            // SAFETY: every pointer is valid for the call; the output is copied before it is freed.
            unsafe {
                let (mut next, mut attributes, mut expiry) = (self.context.unwrap_or(zeroed()), 0u32, 0i64);
                let code = InitializeSecurityContextW(
                    &self.credentials, self.context.as_ref().map_or(null(), |c| c), self.target.as_ptr(),
                    ISC_REQ_ALLOCATE_MEMORY, 0, 0, if self.context.is_some() { &input } else { null() }, 0,
                    &mut next, &mut out, &mut attributes, &mut expiry,
                );
                let token = match output.pvBuffer.is_null() {
                    true => Vec::new(),
                    false => std::slice::from_raw_parts(output.pvBuffer as *const u8, output.cbBuffer as usize).to_vec(),
                };
                if output.pvBuffer != null_mut() {
                    FreeContextBuffer(output.pvBuffer);
                }
                if code < 0 {
                    return Err(format!("Windows could not sign in to this server ({code:#x})"));
                }
                self.context = Some(next);
                Ok(token)
            }
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: both handles are ours and are released once.
            unsafe {
                if let Some(c) = &self.context {
                    DeleteSecurityContext(c);
                }
                FreeCredentialsHandle(&self.credentials);
            }
        }
    }
}

#[cfg(target_os = "android")]
mod system {
    pub struct Context;
    impl Context {
        pub fn new(_: &str) -> Result<Self, String> {
            Err("not available on Android".into())
        }
        pub fn step(&mut self, _: &[u8]) -> Result<Vec<u8>, String> {
            Err("not available on Android".into())
        }
    }
}

pub use system::Context;
