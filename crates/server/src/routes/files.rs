use super::*;

#[derive(Deserialize)]
pub(super) struct JsonSendFileReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    destination: Option<serde_json::Value>,
    file_name: String,
    #[serde(alias = "data_base64")]
    bytes_base64: String,
    #[serde(default)]
    open_after: bool,
}

fn parse_destination_json(val: Option<&serde_json::Value>) -> FileDestination {
    match val {
        None | Some(serde_json::Value::Null) => FileDestination::Desktop,
        Some(serde_json::Value::String(s)) => parse_destination(Some(s.as_str())),
        Some(serde_json::Value::Object(map)) => {
            if let Some(serde_json::Value::String(custom)) = map.get("custom") {
                parse_destination(Some(custom.as_str()))
            } else {
                FileDestination::Desktop
            }
        }
        Some(_) => FileDestination::Desktop,
    }
}

pub(super) struct ParsedFileUpload {
    station_ids: Vec<String>,
    all: bool,
    destination: FileDestination,
    file_name: String,
    bytes: Vec<u8>,
    open_after: bool,
}

fn parse_station_ids_field(raw: &str, acc: &mut Vec<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with('[') {
        if let Ok(list) = serde_json::from_str::<Vec<String>>(trimmed) {
            acc.extend(list.into_iter().filter(|s| !s.trim().is_empty()));
            return;
        }
    }
    for part in trimmed.split(',') {
        let s = part.trim();
        if !s.is_empty() {
            acc.push(s.to_string());
        }
    }
}

fn parse_destination(raw: Option<&str>) -> FileDestination {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => FileDestination::Desktop,
        Some(s) if s.eq_ignore_ascii_case("desktop") => FileDestination::Desktop,
        Some(custom) => FileDestination::Custom(custom.to_string()),
    }
}

pub(super) async fn parse_multipart_upload(
    mut multipart: Multipart,
) -> Result<ParsedFileUpload, ApiErr> {
    let mut station_ids = Vec::new();
    let mut all = false;
    let mut dest_raw: Option<String> = None;
    let mut custom_path: Option<String> = None;
    let mut explicit_name: Option<String> = None;
    let mut open_after = false;
    let mut uploaded_file_name: Option<String> = None;
    let mut file_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Błąd multipart: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "station_ids" | "station_id" => {
                if let Ok(text) = field.text().await {
                    parse_station_ids_field(&text, &mut station_ids);
                }
            }
            "all" => {
                if let Ok(text) = field.text().await {
                    let t = text.trim();
                    all = t.eq_ignore_ascii_case("true") || t == "1";
                }
            }
            "destination" => {
                if let Ok(text) = field.text().await {
                    dest_raw = Some(text);
                }
            }
            "destination_path" | "custom_path" => {
                if let Ok(text) = field.text().await {
                    custom_path = Some(text);
                }
            }
            "open_after" => {
                if let Ok(text) = field.text().await {
                    let t = text.trim();
                    open_after = t.eq_ignore_ascii_case("true") || t == "1";
                }
            }
            "file_name" => {
                if let Ok(text) = field.text().await {
                    explicit_name = Some(text);
                }
            }
            "file" => {
                uploaded_file_name = field.file_name().map(str::to_string);
                let data = field.bytes().await.map_err(|e| {
                    err_json(
                        StatusCode::BAD_REQUEST,
                        format!("Nie można odczytać pliku: {e}"),
                    )
                })?;
                if data.len() > MAX_SEND_FILE_BYTES {
                    return Err(err_json(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "Przekroczono maksymalny rozmiar przesyłanego pliku (limit 60 MB)",
                    ));
                }
                file_bytes = Some(data.to_vec());
            }
            _ => {}
        }
    }

    let bytes = file_bytes.ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "Brak pola 'file'"))?;
    let raw_name = explicit_name
        .filter(|s| !s.trim().is_empty())
        .or(uploaded_file_name)
        .unwrap_or_else(|| "plik.bin".to_string());

    let destination = match dest_raw.as_deref().map(str::trim) {
        Some(d) if d.eq_ignore_ascii_case("custom") => parse_destination(custom_path.as_deref()),
        other => parse_destination(other),
    };

    Ok(ParsedFileUpload {
        station_ids,
        all,
        destination,
        file_name: sanitize_file_name(&raw_name, "plik.bin"),
        bytes,
        open_after,
    })
}

pub(super) async fn post_files_send(
    State(state): State<SharedState>,
    req: Request<Body>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let upload = if content_type.starts_with("multipart/form-data") {
        let multipart = Multipart::from_request(req, &state)
            .await
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Błąd formularza: {e}")))?;
        parse_multipart_upload(multipart).await?
    } else {
        let raw = to_bytes(req.into_body(), MAX_UPLOAD_BYTES)
            .await
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Błąd odczytu body: {e}")))?;
        let parsed: JsonSendFileReq = serde_json::from_slice(&raw)
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Nieprawidłowy JSON: {e}")))?;
        let bytes = BASE64_STANDARD
            .decode(parsed.bytes_base64.trim().as_bytes())
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Błędny Base64: {e}")))?;
        ParsedFileUpload {
            station_ids: parsed.station_ids,
            all: parsed.all,
            destination: parse_destination_json(parsed.destination.as_ref()),
            file_name: sanitize_file_name(&parsed.file_name, "plik.bin"),
            bytes,
            open_after: parsed.open_after,
        }
    };

    if upload.bytes.len() > MAX_SEND_FILE_BYTES {
        return Err(err_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Przekroczono maksymalny rozmiar przesyłanego pliku (limit 60 MB)",
        ));
    }

    let targets = {
        let guard = state.read().await;
        guard.collect_target_senders(&upload.station_ids, upload.all)
    };

    let mut dispatched = Vec::with_capacity(targets.len());
    let mut outgoing = Vec::with_capacity(targets.len());

    for (station_id, _, tx) in targets {
        let request_id = Uuid::new_v4().to_string();
        dispatched.push(json!({
            "station_id": station_id,
            "request_id": request_id
        }));
        outgoing.push((
            tx,
            ServerCommand::SendFile {
                request_id,
                destination: upload.destination.clone(),
                file_name: upload.file_name.clone(),
                bytes: upload.bytes.clone(),
                open_after: upload.open_after,
            },
        ));
    }

    dispatch_commands(outgoing).await;
    Ok(Json(json!({
        "ok": true,
        "file_name": upload.file_name,
        "count": dispatched.len(),
        "sent_count": dispatched.len(),
        "dispatched": dispatched
    })))
}

#[derive(Deserialize)]
pub(super) struct CollectFilesReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    batch_folder: Option<String>,
    source_subpath: Option<String>,
}

pub(super) async fn trigger_collect_files_internal(
    state: SharedState,
    station_ids: Vec<String>,
    all: bool,
    batch_folder: Option<String>,
    source_subpath: Option<String>,
) -> Result<serde_json::Value, ApiErr> {
    let safe_batch = match batch_folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => sanitize_single_segment(raw)
            .filter(|clean| clean == raw)
            .ok_or_else(|| {
                err_json(
                    StatusCode::BAD_REQUEST,
                    "Nieprawidłowa nazwa folderu partii",
                )
            })?,
        None => format!("Prace_{}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")),
    };

    let targets = {
        let mut guard = state.write().await;
        let batch_dir = guard.paths.collected_dir.join(&safe_batch);
        std::fs::create_dir_all(&batch_dir)
            .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        guard.refresh_collected_batches();
        guard.collect_target_senders(&station_ids, all)
    };

    let clean_subpath = source_subpath.unwrap_or_default().trim().to_string();
    let mut dispatched = Vec::with_capacity(targets.len());
    let mut outgoing = Vec::with_capacity(targets.len());

    for (station_id, _, tx) in targets {
        let request_id = Uuid::new_v4().to_string();
        dispatched.push(json!({
            "station_id": station_id,
            "request_id": request_id
        }));
        outgoing.push((
            tx,
            ServerCommand::CollectFiles {
                request_id,
                batch_folder: safe_batch.clone(),
                source_subpath: clean_subpath.clone(),
            },
        ));
    }

    dispatch_commands(outgoing).await;
    Ok(json!({
        "ok": true,
        "batch_folder": safe_batch,
        "count": dispatched.len(),
        "sent_count": dispatched.len(),
        "dispatched": dispatched
    }))
}

pub(super) async fn post_files_collect(
    State(state): State<SharedState>,
    Json(req): Json<CollectFilesReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let payload = trigger_collect_files_internal(
        state,
        req.station_ids,
        req.all,
        req.batch_folder,
        req.source_subpath,
    )
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize, Default)]
pub(super) struct CollectedFileQuery {
    #[serde(default)]
    inline: Option<String>,
}

fn is_inline_requested(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        let t = v.trim();
        t == "1" || t.eq_ignore_ascii_case("true")
    })
}

fn resolve_inline_content_type(file_name: &str, guessed_mime: &str) -> Option<&'static str> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".png") {
        return Some("image/png");
    }
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        return Some("image/jpeg");
    }
    if lower.ends_with(".webp") {
        return Some("image/webp");
    }
    if lower.ends_with(".gif") {
        return Some("image/gif");
    }
    if lower.ends_with(".pdf") || guessed_mime == "application/pdf" {
        return Some("application/pdf");
    }
    // Pliki tekstowe, kodu źródłowego oraz HTML/SVG zawsze jako czysty tekst (ochrona przed XSS).
    const TEXT_EXTS: &[&str] = &[
        ".txt", ".md", ".csv", ".json", ".py", ".js", ".ts", ".css", ".xml", ".rs", ".c", ".cpp",
        ".h", ".hpp", ".java", ".ps1", ".bat", ".html", ".htm", ".svg", ".toml", ".yaml", ".yml",
        ".log",
    ];
    if TEXT_EXTS.iter().any(|ext| lower.ends_with(ext)) {
        return Some("text/plain; charset=utf-8");
    }
    None
}

pub(super) async fn get_collected_file(
    State(state): State<SharedState>,
    Path((batch, file)): Path<(String, String)>,
    Query(query): Query<CollectedFileQuery>,
) -> Result<Response, ApiErr> {
    let Some(clean_batch) = sanitize_single_segment(&batch).filter(|s| s == &batch) else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowa ścieżka partii",
        ));
    };
    let Some(clean_file) = sanitize_single_segment(&file).filter(|s| s == &file) else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowa nazwa pliku",
        ));
    };

    let collected_dir = {
        let guard = state.read().await;
        guard.paths.collected_dir.clone()
    };

    let base_canon = tokio::fs::canonicalize(&collected_dir)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Katalog prac nie istnieje"))?;
    let candidate = collected_dir.join(&clean_batch).join(&clean_file);
    let file_canon = tokio::fs::canonicalize(&candidate)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Plik nie istnieje"))?;

    if !file_canon.starts_with(&base_canon) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Niedozwolone wyjście poza katalog zebranych prac",
        ));
    }

    let meta = tokio::fs::metadata(&file_canon)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Plik niedostępny"))?;
    if !meta.is_file() {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            "Wskazana ścieżka nie jest plikiem",
        ));
    }

    let bytes = tokio::fs::read(&file_canon)
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mime = mime_guess::from_path(&file_canon).first_or_octet_stream();
    let safe_hdr_name = clean_file.replace('"', "_");
    let want_inline = is_inline_requested(query.inline.as_deref());
    let inline_ct = if want_inline {
        resolve_inline_content_type(&clean_file, mime.as_ref())
    } else {
        None
    };

    let (content_type, disp) = if let Some(ct) = inline_ct {
        (
            ct.to_string(),
            format!("inline; filename=\"{safe_hdr_name}\""),
        )
    } else {
        (
            mime.as_ref().to_string(),
            format!("attachment; filename=\"{safe_hdr_name}\""),
        )
    };

    let mut resp = (StatusCode::OK, bytes).into_response();
    if let Ok(ct) = HeaderValue::from_str(&content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cd) = HeaderValue::from_str(&disp) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub(super) async fn get_collected_batch_zip(
    State(state): State<SharedState>,
    Path(batch): Path<String>,
) -> Result<Response, ApiErr> {
    let Some(clean_batch) = sanitize_single_segment(&batch).filter(|s| s == &batch) else {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowa ścieżka partii",
        ));
    };

    let collected_dir = {
        let guard = state.read().await;
        guard.paths.collected_dir.clone()
    };

    let base_canon = tokio::fs::canonicalize(&collected_dir)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Katalog prac nie istnieje"))?;
    let batch_dir = collected_dir.join(&clean_batch);
    let batch_canon = tokio::fs::canonicalize(&batch_dir)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Paczka prac nie istnieje"))?;

    if !batch_canon.starts_with(&base_canon) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Niedozwolone wyjście poza katalog zebranych prac",
        ));
    }

    let mut entries = Vec::new();
    let mut rd = tokio::fs::read_dir(&batch_canon)
        .await
        .map_err(|_| err_json(StatusCode::NOT_FOUND, "Nie można odczytać katalogu prac"))?;

    while let Some(entry) = rd
        .next_entry()
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        let path = entry.path();
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await {
            if meta.is_file() && !meta.file_type().is_symlink() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if let Ok(bytes) = tokio::fs::read(&path).await {
                        entries.push((name.to_string(), bytes));
                    }
                }
            }
        }
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let zip_bytes =
        tokio::task::spawn_blocking(move || crate::zip_writer::build_zip_archive(&entries))
            .await
            .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| err_json(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()))?;

    let safe_zip_name = format!("{}.zip", clean_batch.replace('"', "_"));
    let disp = format!("attachment; filename=\"{safe_zip_name}\"");

    let mut resp = (StatusCode::OK, zip_bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(cd) = HeaderValue::from_str(&disp) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

pub(super) async fn save_collected_batch_files_with_student(
    collected_dir: &PathBuf,
    batch_folder: &str,
    station_name: &str,
    student_name: &str,
    files: Vec<tablica_protocol::protocol::CollectedFileEntry>,
) -> anyhow::Result<(String, Vec<String>)> {
    tokio::fs::create_dir_all(collected_dir).await?;
    let base_canon = tokio::fs::canonicalize(collected_dir).await?;

    let mut safe_batch_out = sanitize_single_segment(batch_folder)
        .unwrap_or_else(|| format!("Prace_{}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")));
    let mut saved_names = Vec::with_capacity(files.len());

    for entry in files {
        let (safe_session, combined_file) =
            tablica_protocol::model::build_collected_rel_path_with_student(
                &safe_batch_out,
                station_name,
                student_name,
                &entry.relative_path,
            )?;
        safe_batch_out = safe_session.clone();

        let batch_path = collected_dir.join(&safe_session);
        tokio::fs::create_dir_all(&batch_path).await?;
        let batch_canon = tokio::fs::canonicalize(&batch_path).await?;
        if !batch_canon.starts_with(&base_canon) {
            anyhow::bail!("Zablokowano próbę wyjścia poza katalog zebranych prac");
        }

        let target_file = batch_canon.join(&combined_file);
        tokio::fs::write(&target_file, &entry.bytes).await?;
        saved_names.push(combined_file);
    }

    Ok((safe_batch_out, saved_names))
}
