// The window's exe asks for the common controls 6 (today's look for its tooltip and menu).
fn main() {
    println!("cargo:rustc-link-arg-bin=SysBar=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=SysBar=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' \
         version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    );
}
