// Windows: иконка и сведения о версии в mtga-ru.exe
fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon/icon.ico")
            .set("ProductName", "MTGA RU")
            .set("FileDescription", "MTGA RU — русификатор MTG Arena");
        if let Err(e) = res.compile() {
            println!("cargo:warning=иконка exe не встроена: {e}");
        }
    }
}
