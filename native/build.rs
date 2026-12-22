//! 从 Cargo 版本统一生成可执行文件资源和 DPI 清单，无需额外 Rust 构建依赖。
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for file in [
        "app.manifest",
        "app.rc",
        "../Assets/YukiDesk.ico",
        "Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let product_version = format!(
        "{}.{}.{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let version = format!("{product_version}.0");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest = include_str!("app.manifest").replace("@VERSION@", &version);
    let script = include_str!("app.rc")
        .replace("@PRODUCT_VERSION@", &product_version)
        .replace("@VERSION@", &version)
        .replace("@FIELDS@", &version.replace('.', ","));
    // 只把简单相对文件名传给资源编译器，兼容含空格或非 ASCII 的工作区路径。
    fs::write(out.join("YukiDesk.manifest"), manifest).unwrap();
    fs::write(out.join("YukiDesk.rc"), script).unwrap();
    fs::copy("../Assets/YukiDesk.ico", out.join("YukiDesk.ico")).unwrap();
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let (key, program, output) = if msvc {
        ("RC", "rc.exe", "YukiDesk.res")
    } else {
        ("WINDRES", "windres", "YukiDesk.o")
    };
    println!("cargo:rerun-if-env-changed={key}");
    let mut command = Command::new(env::var_os(key).unwrap_or_else(|| program.into()));
    command.current_dir(&out);
    if msvc {
        command.args(["/nologo", "/foYukiDesk.res", "YukiDesk.rc"]);
        println!("cargo:rustc-link-arg-bin=YukiDesk=/MANIFEST:NO");
    } else {
        avoid_duplicate_manifest(&out);
        command.args([
            "--input-format=rc",
            "--output-format=coff",
            "-i",
            "YukiDesk.rc",
            "-o",
            output,
        ]);
    }
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("无法运行 {program}，请设置 {key} 指向资源编译器。{e}"));
    assert!(status.success(), "{program} 资源编译失败");
    println!(
        "cargo:rustc-link-arg-bin=YukiDesk={}",
        out.join(output).display()
    );
}

// 新版 MinGW 在链接结尾自动加入 default-manifest.o。若两个清单均为 ID 1，
// Windows 可能读到不包含 PerMonitorV2 的那个。只在本次链接取消这一项，
// 其余 CRT 终结对象和工具链参数原样保留。
fn avoid_duplicate_manifest(out: &std::path::Path) {
    const AUTO: &str = "%:if-exists(default-manifest.o%s)";
    let linker = env::var_os("RUSTC_LINKER").unwrap_or_else(|| "x86_64-w64-mingw32-gcc".into());
    let Ok(specs) = Command::new(linker).arg("-dumpspecs").output() else {
        return;
    };
    if !specs.status.success() {
        return;
    }
    let dump = String::from_utf8_lossy(&specs.stdout).replace("\r\n", "\n");
    let Some(end) = dump
        .split("\n\n")
        .find(|chunk| chunk.starts_with("*endfile:") && chunk.contains(AUTO))
    else {
        return;
    };
    let path = out.join("resources.specs");
    fs::write(&path, format!("{}\n\n", end.replace(AUTO, ""))).unwrap();
    println!(
        "cargo:rustc-link-arg-bin=YukiDesk=-specs={}",
        path.display()
    );
}
