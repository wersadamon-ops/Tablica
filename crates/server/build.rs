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

fn in_rounded_rect(x: f32, y: f32, left: f32, top: f32, width: f32, height: f32, r: f32) -> bool {
    let right = left + width;
    let bottom = top + height;
    if x < left || x > right || y < top || y > bottom {
        return false;
    }
    let cx = if x < left + r {
        left + r
    } else if x > right - r {
        right - r
    } else {
        return true;
    };
    let cy = if y < top + r {
        top + r
    } else if y > bottom - r {
        bottom - r
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn sample_icon_svg_rgba(sx: f32, sy: f32) -> [u8; 4] {
    if !in_rounded_rect(sx, sy, 4.0, 4.0, 56.0, 56.0, 16.0) {
        return [0, 0, 0, 0];
    }

    let t = ((sx + sy) / 128.0).clamp(0.0, 1.0);
    let bg_r = 37.0 + (26.0 - 37.0) * t;
    let bg_g = 99.0 + (86.0 - 99.0) * t;
    let bg_b = 235.0 + (219.0 - 235.0) * t;

    let in_monitor_outer = in_rounded_rect(sx, sy, 12.6, 14.6, 38.8, 26.8, 5.4);
    let in_monitor_inner = in_rounded_rect(sx, sy, 15.4, 17.4, 33.2, 21.2, 2.6);
    let on_frame = in_monitor_outer && !in_monitor_inner;

    let in_solid_tile = in_rounded_rect(sx, sy, 19.0, 21.0, 11.0, 6.0, 1.5)
        || in_rounded_rect(sx, sy, 34.0, 30.0, 11.0, 6.0, 1.5);
    let in_soft_tile = in_rounded_rect(sx, sy, 34.0, 21.0, 11.0, 6.0, 1.5)
        || in_rounded_rect(sx, sy, 19.0, 30.0, 11.0, 6.0, 1.5);

    let on_stand_stem = (30.6..=33.4).contains(&sx) && (40.0..=48.0).contains(&sy);
    let on_stand_base = (24.0..=40.0).contains(&sx) && (45.6..=48.4).contains(&sy);

    if on_frame || in_solid_tile || on_stand_stem || on_stand_base {
        [255, 255, 255, 255]
    } else if in_soft_tile {
        let blend = |c: f32| (c * 0.45 + 255.0 * 0.55).round().clamp(0.0, 255.0) as u8;
        [blend(bg_r), blend(bg_g), blend(bg_b), 255]
    } else {
        [
            bg_r.round().clamp(0.0, 255.0) as u8,
            bg_g.round().clamp(0.0, 255.0) as u8,
            bg_b.round().clamp(0.0, 255.0) as u8,
            255,
        ]
    }
}

fn render_icon_bgra_top_down(size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size * size * 4);
    let offsets = [0.125_f32, 0.375_f32, 0.625_f32, 0.875_f32];
    let scale = 64.0 / (size as f32);
    let samples_total = (offsets.len() * offsets.len()) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;
            let mut opaque_samples = 0.0_f32;
            for &oy in &offsets {
                for &ox in &offsets {
                    let sx = (x as f32 + ox) * scale;
                    let sy = (y as f32 + oy) * scale;
                    let [r, g, b, a] = sample_icon_svg_rgba(sx, sy);
                    if a > 0 {
                        sum_r += r as f32;
                        sum_g += g as f32;
                        sum_b += b as f32;
                        sum_a += a as f32;
                        opaque_samples += 1.0;
                    }
                }
            }
            if opaque_samples > 0.0 {
                let b = (sum_b / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let g = (sum_g / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let r = (sum_r / opaque_samples).round().clamp(0.0, 255.0) as u8;
                let a = (sum_a / samples_total).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[b, g, r, a]);
            } else {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    out
}

fn build_dib_entry(size: usize) -> Vec<u8> {
    let top_down_bgra = render_icon_bgra_top_down(size);
    let xor_len = size * size * 4;
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_len = size * and_row_bytes;
    let mut dib = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(xor_len as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up XOR pixels (BGRA)
    for y in (0..size).rev() {
        let row_start = y * size * 4;
        dib.extend_from_slice(&top_down_bgra[row_start..row_start + size * 4]);
    }
    // Bottom-up 1bpp AND mask (DWORD-aligned)
    let mut row = vec![0u8; and_row_bytes];
    for y in (0..size).rev() {
        row.fill(0);
        for x in 0..size {
            let alpha = top_down_bgra[(y * size + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

fn build_multi_size_ico_bytes(sizes: &[usize]) -> Vec<u8> {
    let entries: Vec<(usize, Vec<u8>)> = sizes.iter().map(|&s| (s, build_dib_entry(s))).collect();
    let dir_bytes = 6 + 16 * entries.len();
    let total_dib: usize = entries.iter().map(|(_, d)| d.len()).sum();
    let mut ico = Vec::with_capacity(dir_bytes + total_dib);

    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut offset = dir_bytes;
    for (size, dib) in &entries {
        let dim_byte = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim_byte);
        ico.push(dim_byte);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += dib.len();
    }

    for (_, dib) in entries {
        ico.extend_from_slice(&dib);
    }
    ico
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
        build_multi_size_ico_bytes(&[16, 32, 48, 64, 256]),
    )
    .is_err()
    {
        return;
    }

    let ver = env!("CARGO_PKG_VERSION");
    let rc_body = format!(
        "1 ICON \"tablica_teacher.ico\"\n\
         1 VERSIONINFO\n\
         FILEVERSION 4,0,0,0\n\
         PRODUCTVERSION 4,0,0,0\n\
         FILEOS 0x40004\n\\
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
