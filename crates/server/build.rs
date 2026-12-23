use std::path::{Path, PathBuf};
use std::process::Command;

fn prepare_embedded_agent(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=TABLICA_EMBED_AGENT_EXE");
    let dst = out_dir.join("embedded_agent.bin");

    if let Some(src_os) = std::env::var_os("TABLICA_EMBED_AGENT_EXE") {
        let src = PathBuf::from(src_os);
        if src.is_file() {
            println!("cargo:rerun-if-changed={}", src.display());
            std::fs::copy(&src, &dst)?;
            return Ok(());
        }
    }

    std::fs::write(&dst, [])?;
    Ok(())
}

fn find_windres() -> Option<PathBuf> {
    if let Ok(out) = Command::new("windres").arg("--version").output() {
        if out.status.success() {
            return Some(PathBuf::from("windres"));
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let candidate = PathBuf::from(profile)
            .join(".winlibs")
            .join("mingw64")
            .join("bin")
            .join("windres.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn prepare_windows_icon_resource(out_dir: &Path) {
    let ico_path = out_dir.join("tablica_teacher.ico");
    let rc_path = out_dir.join("tablica_teacher.rc");
    let res_obj = out_dir.join("tablica_teacher_res.o");

    if std::fs::write(
        &ico_path,
        tablica_protocol::icon_gen::build_multi_size_ico(
            &[16, 32, 48, 64, 256],
            tablica_protocol::icon_gen::IconVariant::Teacher,
        ),
    )
    .is_err()
    {
        return;
    }

    let ver = env!("CARGO_PKG_VERSION");
    let rc_body = format!(
        "1 ICON \"tablica_teacher.ico\"\n\
         1 VERSIONINFO\n\
         FILEVERSION 4,1,0,0\n\
         PRODUCTVERSION 4,1,0,0\n\
         FILEOS 0x40004\n\
         FILETYPE 0x1\n\
         BEGIN\n\
           BLOCK \"StringFileInfo\"\n\
           BEGIN\n\
             BLOCK \"040904B0\"\n\
             BEGIN\n\
               VALUE \"CompanyName\", \"Tablica Lab RMM\\0\"\n\
               VALUE \"FileDescription\", \"Tablica Nauczyciel - Panel i Instalator RMM\\0\"\n\
               VALUE \"FileVersion\", \"{ver}.0\\0\"\n\
               VALUE \"InternalName\", \"TablicaNauczyciel\\0\"\n\
               VALUE \"OriginalFilename\", \"TablicaNauczyciel.exe\\0\"\n\
               VALUE \"ProductName\", \"Tablica RMM\\0\"\n\
               VALUE \"ProductVersion\", \"{ver}.0\\0\"\n\
             END\n\
           END\n\
           BLOCK \"VarFileInfo\"\n\
           BEGIN\n\
             VALUE \"Translation\", 0x0409, 1200\n\
           END\n\
         END\n"
    );
    if std::fs::write(&rc_path, rc_body).is_err() {
        return;
    }

    let Some(windres_bin) = find_windres() else {
        println!("cargo:warning=windres nie znaleziony - EXE bez zasobu ikony");
        return;
    };

    match Command::new(&windres_bin)
        .current_dir(out_dir)
        .args([
            "tablica_teacher.rc",
            "-O",
            "coff",
            "-o",
            "tablica_teacher_res.o",
        ])
        .output()
    {
        Ok(output) if output.status.success() && res_obj.is_file() => {
            println!(
                "cargo:rustc-link-arg-bin=TablicaNauczyciel={}",
                res_obj.display()
            );
        }
        Ok(output) => {
            println!(
                "cargo:warning=windres zakonczyl sie bledem: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Err(err) => {
            println!("cargo:warning=Nie mozna uruchomic windres: {err}");
        }
    }
}

fn prepare_embedded_assistant(out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=TABLICA_EMBED_ASSISTANT_EXE");
    let dst = out_dir.join("embedded_assistant.bin");

    if let Some(src_os) = std::env::var_os("TABLICA_EMBED_ASSISTANT_EXE") {
        let src = PathBuf::from(src_os);
        if src.is_file() {
            println!("cargo:rerun-if-changed={}", src.display());
            std::fs::copy(&src, &dst)?;
            return Ok(());
        }
    }

    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let fallback = PathBuf::from(manifest_dir)
            .join("..")
            .join("..")
            .join("tools")
            .join("asystent-ucznia")
            .join("AsystentUcznia.exe");
        if fallback.is_file() {
            println!("cargo:rerun-if-changed={}", fallback.display());
            std::fs::copy(&fallback, &dst)?;
            return Ok(());
        }
    }

    std::fs::write(&dst, [])?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or("Missing OUT_DIR environment variable")?;

    prepare_embedded_agent(&out_dir)?;
    prepare_embedded_assistant(&out_dir)?;
    prepare_windows_icon_resource(&out_dir);
    Ok(())
}
