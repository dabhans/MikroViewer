// The version comes from package.json, so the app, the installer and the release tag always match.
// On Windows the exe also gets its icon and version information.

fn main() {
    println!("cargo::rerun-if-changed=../package.json");
    println!("cargo::rerun-if-changed=../build/icon.ico");
    let text = std::fs::read_to_string("../package.json").expect("package.json");
    let version = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("\"version\":"))
        .map(|v| v.trim_matches([' ', ',', '"']).to_string())
        .expect("version in package.json");
    println!("cargo::rustc-env=MV_VERSION={version}");

    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut parts = version.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0));
        let mut next = || parts.next().unwrap_or(0);
        let number = (next() << 48) | (next() << 32) | (next() << 16);
        winresource::WindowsResource::new()
            .set_icon("../build/icon.ico")
            .set("ProductName", "MikroViewer")
            .set("FileDescription", "MikroViewer")
            .set("ProductVersion", &version)
            .set("FileVersion", &version)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, number)
            .set_version_info(winresource::VersionInfo::FILEVERSION, number)
            .compile()
            .expect("Windows resources");
    }
}
