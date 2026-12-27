#![expect(
    unsafe_code,
    reason = "SetProcessMitigationPolicy takes an untyped buffer"
)]

use windows::Win32::System::SystemServices::{
    PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY,
    PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY_0,
};
use windows::Win32::System::Threading::{
    ProcessExtensionPointDisablePolicy, SetProcessMitigationPolicy,
};

// Overlays can use more memory than the application. Asking for signed DLLs instead
// would make Windows show a Bad Image dialog for each rejected DLL.
pub fn disable_global_hooks() {
    let policy = PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY {
        Anonymous: PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY_0 { Flags: 1 },
    };
    // SAFETY: The pointer and size describe the policy selected by the first argument.
    let _ = unsafe {
        SetProcessMitigationPolicy(
            ProcessExtensionPointDisablePolicy,
            (&raw const policy).cast(),
            size_of_val(&policy),
        )
    };
}
