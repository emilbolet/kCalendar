fn main() {
    slint_build::compile("ui/app.slint").expect("Slint UI failed to compile");
    #[cfg(windows)]
    windows_resources();
}

/// The icon Explorer and the taskbar show for kcalendar.exe, and its file properties.
#[cfg(windows)]
fn windows_resources() {
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../packaging/windows/kcalendar.ico")
        .set("ProductName", "kCalendar")
        .set("CompanyName", "Bolet.io")
        .set(
            "FileDescription",
            "kCalendar (unofficial calendar for Infomaniak kSuite)",
        );
    res.compile().expect("Windows resources failed to compile");
}
