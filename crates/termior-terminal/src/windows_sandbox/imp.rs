//! Windows implementation of the AppContainer confinement primitives.

use super::{build_command_line, AppContainerError};
use std::fs::File;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::sync::Arc;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, SetHandleInformation, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W,
    NO_MULTIPLE_TRUSTEE, SET_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    FreeSid, GetLengthSid, ACL, PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc, HeapFree, HEAP_ZERO_MEMORY};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

/// The access the container is granted on the shared directory.
///
/// This is `FILE_ALL_ACCESS` without `WRITE_DAC` and `WRITE_OWNER`. `FILE_ALL_ACCESS`
/// hands the container the right to rewrite the security descriptors of everything it
/// is given, which would let a confined process take ownership of the workspace and
/// change who else may enter it. The remaining rights are everything a task needs to
/// read, write and run inside the workspace.
const CONTAINER_ACCESS: u32 = 0x0013_01FF;

/// `WRITE_DAC`: the right to change the discretionary ACL of an object.
const WRITE_DAC: u32 = 0x0004_0000;

/// Environment variables the sandbox copies from the parent process.
///
/// The list is deliberately short. Anything that can carry a credential
/// (tokens, API keys, cloud config, SSH material) stays out of the sandbox.
const INHERITED_ENVIRONMENT: &[&str] = &[
    "SystemRoot",
    "windir",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "NUMBER_OF_PROCESSORS",
    "COMPUTERNAME",
    "SystemDrive",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "ALLUSERSPROFILE",
    "PUBLIC",
];

/// Environment variables that point at the sandbox home directory.
///
/// These are rewritten rather than inherited so a tool that insists on a home
/// directory writes inside the granted workspace instead of the real user
/// profile.
const HOME_ENVIRONMENT: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
];

/// Owns the AppContainer SID for the lifetime of a prepared environment.
pub struct AppContainer {
    sid: PSID,
    temporary: Option<Arc<TemporaryProfile>>,
}

struct TemporaryProfile(Vec<u16>);

impl Drop for TemporaryProfile {
    fn drop(&mut self) {
        // SAFETY: this name was created exclusively for this profile.
        let result = unsafe { DeleteAppContainerProfile(self.0.as_ptr()) };
        if result < 0 {
            log::warn!("could not delete temporary AppContainer profile: {result:#x}");
        }
    }
}

unsafe impl Send for AppContainer {}

impl AppContainer {
    /// Resolve, creating if needed, the AppContainer profile SID.
    pub fn resolve(name: &str) -> Result<Self, AppContainerError> {
        Self::create(name, false)
    }

    /// Create an exclusive identity for disposable workspaces. Keep it registered
    /// until the last process and its job object have been released.
    pub fn temporary() -> Result<Self, AppContainerError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "Termior.{}.{:x}.{sequence:x}",
            std::process::id(),
            now.as_nanos()
        );
        Self::create(&name, true)
    }

    fn create(name: &str, temporary: bool) -> Result<Self, AppContainerError> {
        if name.contains('\0') {
            return Err(AppContainerError::Profile("invalid profile name".into()));
        }
        let wide = wide_null(name);
        let mut created: PSID = std::ptr::null_mut();
        // SAFETY: the profile name, display name, and description are valid null-terminated
        // UTF-16 strings; no capabilities are requested, so the capability pointer is null
        // and the count is zero.
        let created_result = unsafe {
            CreateAppContainerProfile(
                wide.as_ptr(),
                wide.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                0,
                &mut created,
            )
        };
        if created_result >= 0 && !created.is_null() {
            return Ok(Self {
                sid: created,
                temporary: temporary.then(|| Arc::new(TemporaryProfile(wide))),
            });
        }
        // Deriving a SID does not create the profile's data store. Only reuse a
        // derived SID after Windows confirms that the profile already exists.
        const PROFILE_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;
        if !temporary && created_result == PROFILE_ALREADY_EXISTS {
            if let Some(sid) = derive_sid(&wide) {
                return Ok(Self {
                    sid,
                    temporary: None,
                });
            }
        }
        Err(AppContainerError::Profile(format!(
            "cannot create the Windows AppContainer profile {name}: hr={created_result:#x}"
        )))
    }

    /// The resolved SID.
    pub fn sid(&self) -> PSID {
        self.sid
    }

    /// Grant access only to a quiescent, disposable tree. The preflight cannot
    /// prevent concurrent link swaps, and deleting a profile does not revoke ACEs.
    pub fn grant(&self, path: &Path) -> Result<(), AppContainerError> {
        check_grant_tree(path).map_err(|error| {
            AppContainerError::Acl(format!("cannot share {}: {error}", path.display()))
        })?;
        grant_directory_to(path, self.sid)
    }

    /// Compatibility entry point. Never alter ACLs outside the requested root.
    pub fn grant_with_ancestors(&self, path: &Path) -> Result<(), AppContainerError> {
        self.grant(path)
    }

    /// Launch a command inside the container.
    pub fn spawn(
        &self,
        program: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<ConfinedProcess, AppContainerError> {
        spawn_in_container(self, program, args, cwd, None)
    }

    /// Launch a command inside the container with piped standard streams.
    pub fn spawn_piped(
        &self,
        program: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<PipedConfinedProcess, AppContainerError> {
        spawn_piped_in_container(self, program, args, cwd)
    }
}

/// Resolve the SID of an existing AppContainer profile.
///
/// `DeriveAppContainerSidFromAppContainerName` returns `S_OK` (0) on success and a
/// negative HRESULT on failure.
fn derive_sid(name: &[u16]) -> Option<PSID> {
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: `name` is a valid null-terminated UTF-16 string and `sid` is a valid
    // out-pointer for the duration of the call.
    let derived = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
    (derived >= 0 && !sid.is_null()).then_some(sid)
}

impl Drop for AppContainer {
    fn drop(&mut self) {
        if !self.sid.is_null() {
            // SAFETY: `self.sid` was allocated by the AppContainer API and is freed once.
            unsafe {
                FreeSid(self.sid);
            }
        }
    }
}

/// A process running inside the AppContainer.
pub struct ConfinedProcess {
    pid: u32,
    handle: HANDLE,
    job: Job,
    _profile: Option<Arc<TemporaryProfile>>,
}

impl ConfinedProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Terminate the confined process.
    pub fn kill(&mut self) {
        // SAFETY: the handle is owned by this struct and open for the call.
        unsafe {
            TerminateJobObject(self.job.handle, 1);
        }
    }

    /// Wait for the confined process to exit and return its exit code.
    pub fn wait(&mut self, timeout: std::time::Duration) -> Option<u32> {
        // SAFETY: the handle is owned by this struct and is open for the call.
        let result = unsafe {
            WaitForSingleObject(
                self.handle,
                timeout.as_millis().min(u32::MAX as u128) as u32,
            )
        };
        if result != 0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: the handle is open and `code` is a valid out-parameter.
        let ok = unsafe { GetExitCodeProcess(self.handle, &mut code) };
        if ok == 0 {
            None
        } else {
            // The root has exited. Stop descendants before callers drain pipes,
            // otherwise an orphan holding stdout open can block them indefinitely.
            self.kill();
            Some(code)
        }
    }
}

impl Drop for ConfinedProcess {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateProcessW` and is closed exactly once.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// A confined process whose standard streams are pipes owned by the parent.
pub struct PipedConfinedProcess {
    inner: ConfinedProcess,
    stdout: Option<File>,
    stderr: Option<File>,
}

impl PipedConfinedProcess {
    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    pub fn take_stdout(&mut self) -> Option<File> {
        self.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<File> {
        self.stderr.take()
    }

    /// Wait for the confined process to exit and return its exit code.
    pub fn wait(&mut self, timeout: std::time::Duration) -> Option<u32> {
        self.inner.wait(timeout)
    }

    /// Terminate the confined process and its descendants.
    pub fn kill(&mut self) {
        self.inner.kill();
    }
}

/// A Windows Job Object that kills every process in its tree when the handle closes.
struct Job {
    handle: HANDLE,
}

impl Job {
    /// Create a job with `KILL_ON_JOB_CLOSE`.
    fn new() -> Result<Self, AppContainerError> {
        // SAFETY: a null name creates an unnamed job owned by this handle.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(AppContainerError::Spawn(format!(
                "cannot create the sandbox job object: os error {}",
                std::io::Error::last_os_error()
            )));
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the handle was just created and the information structure matches the
        // Windows layout for `JobObjectExtendedLimitInformation`.
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            // SAFETY: the handle is owned by this function and is closed exactly once.
            unsafe {
                CloseHandle(handle);
            }
            return Err(AppContainerError::Spawn(format!(
                "cannot configure the sandbox job object: os error {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(Self { handle })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this struct and is closed exactly once.
        // Closing it terminates every process still in the job.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// Propagating an inheritable ACE to a hard link also affects the file's
/// other names. Check the whole fixture before the first ACL write.
fn check_grant_tree(root: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let reject_reparse = |path: &Path| {
        let metadata = path.symlink_metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "reparse point in grant path",
            ));
        }
        Ok(metadata)
    };
    for ancestor in root
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        reject_reparse(ancestor)?;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = reject_reparse(&path)?;
        if metadata.is_dir() {
            for entry in path.read_dir()? {
                pending.push(entry?.path());
            }
        } else {
            let file = File::open(path)?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the opened file owns the handle and info is a valid output buffer.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(Error::last_os_error());
            }
            if info.nNumberOfLinks != 1 {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "hard link in grant tree",
                ));
            }
        }
    }
    Ok(())
}

/// Merge one workspace grant without changing the ACLs of its ancestors.
fn grant_directory_to(path: &Path, sid: PSID) -> Result<(), AppContainerError> {
    // SAFETY: `sid` is a valid SID.
    let length = unsafe { GetLengthSid(sid) };
    if length == 0 {
        return Err(AppContainerError::Profile(
            "invalid AppContainer SID".into(),
        ));
    }
    // The trustee carries the SID itself. `TRUSTEE_IS_SID` means `ptstrName` points
    // at a `PSID`, not at a name, so the raw SID goes there.
    let trustee = TRUSTEE_W {
        pMultipleTrustee: std::ptr::null_mut(),
        MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
        TrusteeForm: TRUSTEE_IS_SID,
        TrusteeType: TRUSTEE_IS_USER,
        ptstrName: sid as *mut u16,
    };
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: CONTAINER_ACCESS,
        // `SET_ACCESS` replaces the container's own entry instead of stacking a new
        // one on top of it, so granting the same directory twice does not grow the
        // DACL.
        grfAccessMode: SET_ACCESS,
        // Only a directory can pass its access down to the files below it. A file
        // grant applies to that file alone.
        grfInheritance: if path.is_dir() {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            windows_sys::Win32::Security::NO_INHERITANCE
        },
        Trustee: trustee,
    };
    // The current DACL is the base for the merge. Building the new ACL without it
    // would produce a one-entry ACL that replaces everything else on the path.
    let wide = wide_null(path.as_os_str());
    let mut existing: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `wide` is a valid null-terminated path and both out-parameters are
    // valid for the duration of the call.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            windows_sys::Win32::Security::DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut existing,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(AppContainerError::Acl(format!(
            "cannot read the ACL of {}: status={status:#x}",
            path.display()
        )));
    }
    let mut merged: *mut ACL = std::ptr::null_mut();
    // SAFETY: `entry` is a valid explicit access entry for one trustee, and the
    // trustee points at the live SID, which outlives the call.
    let status = unsafe {
        SetEntriesInAclW(
            1,
            &entry as *const EXPLICIT_ACCESS_W,
            existing,
            &mut merged as *mut *mut ACL,
        )
    };
    // SAFETY: the DACL and the security descriptor were allocated by
    // `GetNamedSecurityInfoW`. The DACL pointer points *into* the security
    // descriptor buffer, so only the descriptor itself is freed.
    unsafe {
        if !descriptor.is_null() {
            LocalFree(descriptor);
        }
    }
    if status != 0 || merged.is_null() {
        return Err(AppContainerError::Acl(format!(
            "cannot build the AppContainer grant for {}: status={status:#x}",
            path.display()
        )));
    }
    let result = write_dacl_with_propagation(path, merged);
    // SAFETY: the ACL was allocated by `SetEntriesInAclW` and is freed exactly once.
    unsafe {
        LocalFree(merged as *mut std::ffi::c_void);
    }
    result
}

/// Write `dacl` onto `path` and push it onto the objects below it.
///
/// `SetSecurityInfo` on an open handle writes the DACL and lets Windows
/// re-evaluate inheritance across the subtree, so a file that already existed
/// gets the new rights too. This is the workspace grant, where the container
/// must be able to read the whole workspace.
fn write_dacl_with_propagation(path: &Path, dacl: *mut ACL) -> Result<(), AppContainerError> {
    let handle = open_for_security_write(path)?;
    // SAFETY: `handle` is a valid open handle for the duration of the call and
    // `dacl` is the ACL that was just built for this object.
    let status = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            windows_sys::Win32::Security::DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: the handle was opened by this function and is closed exactly once.
    unsafe {
        CloseHandle(handle);
    }
    if status != 0 {
        return Err(AppContainerError::Acl(format!(
            "cannot grant the AppContainer access to {}: status={status:#x}",
            path.display()
        )));
    }
    Ok(())
}

/// Open a path for a security write, without asking for more than the write
/// needs.
///
/// A directory is opened with `FILE_FLAG_BACKUP_SEMANTICS`, which is what
/// makes `CreateFileW` accept a directory at all. The access mask asks for
/// `WRITE_DAC` and the attributes only, so the handle cannot read the
/// contents of what it opens.
///
/// `GENERIC_READ` is part of the mask because `SetSecurityInfo` on a
/// directory rejects a handle that cannot read it: the security subsystem
/// re-opens the object by name to check the result, and a handle without read
/// access fails that check with `ACCESS_DENIED`. Read access on a directory
/// means the right to list it, not the right to read the files in it, so the
/// container still cannot read what it was not granted.
fn open_for_security_write(path: &Path) -> Result<HANDLE, AppContainerError> {
    let wide = wide_null(path.as_os_str());
    // SAFETY: `wide` is a valid null-terminated path and every out-parameter is
    // valid for the duration of the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | WRITE_DAC | GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(AppContainerError::Acl(format!(
            "cannot open {} for a security write: os error {}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(handle)
}

/// Keep the attribute values alive through CreateProcessW and destruction of
/// the attribute list. Both launch modes join a kill-on-close job at creation.
fn spawn_in_container(
    container: &AppContainer,
    program: &Path,
    args: &[String],
    cwd: &Path,
    stdio: Option<[HANDLE; 3]>,
) -> Result<ConfinedProcess, AppContainerError> {
    let job = Job::new()?;
    let job_list = [job.handle];
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: container.sid(),
        CapabilityCount: 0,
        Capabilities: std::ptr::null_mut(),
        Reserved: 0,
    };
    let mut attributes = AttributeList::new(2 + u32::from(stdio.is_some()))?;
    attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
    attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job_list)?;
    let mut startup = STARTUPINFOEXW {
        StartupInfo: unsafe { std::mem::zeroed() },
        lpAttributeList: attributes.pointer(),
    };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    if let Some(handles) = &stdio {
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles)?;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
    }

    let mut command_line = wide_null(build_command_line(program, args));
    let wide_program = wide_path(program);
    let wide_cwd = wide_path(cwd);
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let mut environment = Vec::new();
    for entry in build_environment_block(&system_root, cwd) {
        environment.extend(entry.encode_utf16());
        environment.push(0);
    }
    environment.push(0);

    let mut information: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: all buffers and handles remain live through this call. Only the
    // three child handles on the explicit list may be inherited in piped mode.
    let created = unsafe {
        CreateProcessW(
            wide_program.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            i32::from(stdio.is_some()),
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            wide_cwd.as_ptr(),
            &startup.StartupInfo,
            &mut information,
        )
    };
    if created == 0 {
        return Err(AppContainerError::Spawn(format!(
            "cannot start the sandboxed command {program:?} in {cwd:?}: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: the child thread handle is owned by us and no longer needed.
    unsafe { CloseHandle(information.hThread) };
    Ok(ConfinedProcess {
        pid: information.dwProcessId,
        handle: information.hProcess,
        job,
        _profile: container.temporary.clone(),
    })
}

fn spawn_piped_in_container(
    container: &AppContainer,
    program: &Path,
    args: &[String],
    cwd: &Path,
) -> Result<PipedConfinedProcess, AppContainerError> {
    let stdin = create_pipe(PipeDirection::ChildReads)?;
    let mut stdout = create_pipe(PipeDirection::ChildWrites)?;
    let mut stderr = create_pipe(PipeDirection::ChildWrites)?;
    let inner = spawn_in_container(
        container,
        program,
        args,
        cwd,
        Some([stdin.child, stdout.child, stderr.child]),
    )?;
    // Drop both ends of stdin here so a reader in the child sees EOF.
    Ok(PipedConfinedProcess {
        inner,
        stdout: stdout.take_parent(),
        stderr: stderr.take_parent(),
    })
}

/// Which end of a pipe the child process owns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PipeDirection {
    /// The child reads from the pipe, so the child owns the read end.
    ChildReads,
    /// The child writes to the pipe, so the child owns the write end.
    ChildWrites,
}

/// Create a pipe whose child end is inheritable and whose parent end is not.
fn create_pipe(direction: PipeDirection) -> Result<Pipe, AppContainerError> {
    use windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT;
    use windows_sys::Win32::System::Pipes::CreatePipe;

    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    // SAFETY: both out-pointers are valid for the call and the attribute pointer is
    // null, so the pipes get the default security descriptor.
    let created = unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) };
    if created == 0 {
        return Err(AppContainerError::Spawn(format!(
            "cannot create a sandbox pipe: os error {}",
            std::io::Error::last_os_error()
        )));
    }
    let (parent, child) = match direction {
        PipeDirection::ChildReads => (write, read),
        PipeDirection::ChildWrites => (read, write),
    };
    // The child end must be inheritable; the parent end must not be, otherwise the
    // child keeps the read side open and the parent never sees end-of-file.
    // SAFETY: both handles are open and owned by this function.
    unsafe {
        if SetHandleInformation(child, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
            let error = std::io::Error::last_os_error();
            CloseHandle(read);
            CloseHandle(write);
            return Err(AppContainerError::Spawn(format!(
                "cannot mark the sandbox pipe inheritable: {error}"
            )));
        }
        if SetHandleInformation(parent, HANDLE_FLAG_INHERIT, 0) == 0 {
            let error = std::io::Error::last_os_error();
            CloseHandle(read);
            CloseHandle(write);
            return Err(AppContainerError::Spawn(format!(
                "cannot clear the sandbox pipe inherit flag: {error}"
            )));
        }
    }
    Ok(Pipe {
        parent: Some(parent),
        child,
    })
}

/// One pipe: a parent end and an inheritable child end.
struct Pipe {
    parent: Option<HANDLE>,
    child: HANDLE,
}

impl Pipe {
    fn take_parent(&mut self) -> Option<File> {
        // SAFETY: take transfers sole ownership of the parent end to File.
        self.parent
            .take()
            .map(|handle| unsafe { File::from_raw_handle(handle.cast()) })
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: each handle is closed exactly once.
        unsafe {
            if let Some(parent) = self.parent.take() {
                CloseHandle(parent);
            }
            if !self.child.is_null() {
                CloseHandle(self.child);
            }
        }
    }
}

/// A `PROC_THREAD_ATTRIBUTE_LIST` that frees itself.
struct AttributeList {
    pointer: *mut std::ffi::c_void,
}

impl AttributeList {
    fn new(count: u32) -> Result<Self, AppContainerError> {
        let mut size = 0usize;
        // SAFETY: passing a null list asks the API for the required buffer size.
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size);
        }
        if size == 0 {
            return Err(AppContainerError::Spawn(
                "cannot size the process attribute list".into(),
            ));
        }
        // SAFETY: `size` is the byte count the API just reported.
        let list = unsafe { HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size) };
        if list.is_null() {
            return Err(AppContainerError::Spawn(
                "cannot allocate the process attribute list".into(),
            ));
        }
        // SAFETY: `list` has the size the API requested.
        let initialized = unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) };
        if initialized == 0 {
            // SAFETY: `list` was allocated above and is freed exactly once.
            unsafe {
                HeapFree(GetProcessHeap(), 0, list as *const std::ffi::c_void);
            }
            return Err(AppContainerError::Spawn(
                "cannot initialize the process attribute list".into(),
            ));
        }
        Ok(Self { pointer: list })
    }

    fn set<T>(&mut self, key: u32, value: &T) -> Result<(), AppContainerError> {
        // SAFETY: each caller passes the matching Win32 type and keeps the
        // value in place until this list is dropped.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                self.pointer,
                0,
                key as usize,
                std::ptr::from_ref(value).cast(),
                std::mem::size_of::<T>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(AppContainerError::Spawn(format!(
                "cannot set process attribute {key:#x}: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    fn pointer(&mut self) -> *mut std::ffi::c_void {
        self.pointer
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: the list was initialized by `AttributeList::new` and is freed once.
        unsafe {
            DeleteProcThreadAttributeList(self.pointer);
            HeapFree(GetProcessHeap(), 0, self.pointer as *const std::ffi::c_void);
        }
    }
}

/// Delete an AppContainer profile by name.
pub fn delete_profile(name: &str) {
    let wide = wide_null(name);
    // SAFETY: `wide` is a valid null-terminated profile name.
    unsafe {
        DeleteAppContainerProfile(wide.as_ptr());
    }
}

/// Build the environment block for a confined process.
///
/// Windows refuses to start an AppContainer process unless the block contains
/// `LOCALAPPDATA` (error 203, `ERROR_ENVVAR_NOT_FOUND`), so that variable is always
/// present. Everything else is copied from the parent through a short allowlist, and
/// every home-like variable is redirected into the granted workspace so a tool that
/// insists on a home directory writes inside the sandbox instead of the real profile.
fn build_environment_block(system_root: &str, home: &Path) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for name in INHERITED_ENVIRONMENT {
        if let Ok(value) = std::env::var(name) {
            if value.is_empty() {
                continue;
            }
            entries.push(format!("{name}={value}"));
        }
    }
    // The sandbox needs a shell and the system tools even when the parent process
    // was started with a stripped environment.
    if !entries.iter().any(|entry| entry.starts_with("SystemRoot=")) {
        entries.push(format!("SystemRoot={system_root}"));
    }
    if !entries.iter().any(|entry| entry.starts_with("windir=")) {
        entries.push(format!("windir={system_root}"));
    }
    if !entries.iter().any(|entry| entry.starts_with("ComSpec=")) {
        entries.push(format!("ComSpec={system_root}\\System32\\cmd.exe"));
    }
    if !entries.iter().any(|entry| entry.starts_with("PATH=")) {
        entries.push(format!(
            "PATH={system_root}\\System32;{system_root};{system_root}\\System32\\Wbem"
        ));
    }
    if !entries.iter().any(|entry| entry.starts_with("OS=")) {
        entries.push("OS=Windows_NT".to_string());
    }
    if !entries.iter().any(|entry| entry.starts_with("PATHEXT=")) {
        entries.push("PATHEXT=.COM;.EXE;.BAT;.CMD".to_string());
    }
    let home = home.display().to_string();
    for name in HOME_ENVIRONMENT {
        entries.push(format!("{name}={home}"));
    }
    entries.sort_by_key(|entry| {
        entry
            .split('=')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    });
    entries
}

/// Encode a string as a null-terminated UTF-16 buffer.
fn wide_null(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = text.as_ref().encode_wide().collect();
    wide.push(0);
    wide
}

/// Encode a path as a null-terminated UTF-16 buffer, without the Windows
/// verbatim (`\\?\`) prefix.
///
/// `std::fs::canonicalize` returns a verbatim path on Windows, and the
/// verbatim form switches off the normalization the Win32 path parser does.
/// A program that is handed one cannot be resolved: `CreateProcessW` reports
/// `ERROR_FILE_NOT_FOUND` for an image that is really there, and a working
/// directory that is handed one is rejected as a UNC path. The prefix is
/// dropped at the API boundary so every caller gets a path the Windows APIs
/// can actually use.
fn wide_path(path: &Path) -> Vec<u16> {
    let text = path.as_os_str().to_string_lossy();
    let trimmed = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text
            .strip_prefix(r"\\?\")
            .map(str::to_owned)
            .unwrap_or(text.to_string()),
    };
    wide_null(trimmed)
}
