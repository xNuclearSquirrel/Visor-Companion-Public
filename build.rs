use std::{env,fs,path::PathBuf,process::Command};
fn main(){
    assert_eq!(env::var("TARGET").unwrap(),"x86_64-pc-windows-msvc");
    let usb=PathBuf::from("vendor/libusb-win32/src");
    let mut c=cc::Build::new();
    c.static_crt(true).flag("/Brepro").include(&usb).include(usb.join("driver"))
        .define("LOG_APPNAME",Some("\"VisorUSB\""))
        .define("_CRT_SECURE_NO_WARNINGS",None).warnings(false);
    for file in ["usb.c","descriptors.c","error.c"]{c.file(usb.join(file));}
    c.file("native/usb_static.c").compile("visor_usb_static");
    let mut cpp=cc::Build::new();
    cpp.cpp(true).std("c++17").static_crt(true).flag("/Brepro").flag_if_supported("/EHsc")
        .flag_if_supported("/utf-8").define("NOMINMAX",None)
        .include("engine").include("vendor").include(&usb).file("native/usb_bridge.cpp");
    for file in ["bulk_wire.cpp","windows_libusb_channel.cpp","duml_codec.cpp","duml_log_reassembler.cpp",
        "dji_file_transfer_protocol.cpp","stock_bootstrap.cpp","authorized_duml_windows.cpp"]{
        cpp.file(PathBuf::from("engine/device").join(file));
    }
    cpp.compile("visor_transport");
    for lib in ["setupapi","advapi32","winusb","cfgmgr32","bcrypt","user32"]{println!("cargo:rustc-link-lib={lib}");}
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon=fs::canonicalize("assets/visor-companion.ico").unwrap().to_string_lossy().trim_start_matches(r"\\?\").replace('\\',"/");
    let rc=out.join("app.rc");let res=out.join("app.res");
    let version=env::var("CARGO_PKG_VERSION").unwrap();
    let numeric_version=["MAJOR","MINOR","PATCH"].map(|part|env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap().parse::<u16>().unwrap().to_string()).join(",")+",0";
    fs::write(&rc,format!(r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numeric_version}
PRODUCTVERSION {numeric_version}
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
 BLOCK "StringFileInfo" BEGIN BLOCK "040904b0" BEGIN
  VALUE "CompanyName", "Visor"
  VALUE "FileDescription", "Visor Companion"
  VALUE "FileVersion", "{version}"
  VALUE "ProductName", "Visor Companion"
  VALUE "ProductVersion", "{version}"
  VALUE "OriginalFilename", "visor-companion.exe"
 END END
 BLOCK "VarFileInfo" BEGIN VALUE "Translation", 0x409, 1200 END
END
"#)).unwrap();
    assert!(Command::new("rc.exe").arg("/nologo").arg("/fo").arg(&res).arg(&rc).status().unwrap().success());
    println!("cargo:rustc-link-arg={}",res.display());
    for path in ["native","engine","vendor","assets"]{println!("cargo:rerun-if-changed={path}");}
}
