fn main() {
    // winfsp-x64.dll pas laden als hij nodig is; die staat niet in PATH maar
    // in de installatiemap van WinFsp (zie winfsp_mount::init_winfsp).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
}
