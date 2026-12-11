use super::*;

pub(super) enum CpuResult {
    Tree(FullCallTree),
    Top(TopFunctionsPage),
    Chart(ChartFrame),
    Empty,
} // CPU import metadata is content-addressed and intentionally has no persisted
// source locator. The file path is session-local display state only. Reopening
// requires explicit reselection plus digest/length and DB-generation checks.
#[derive(Debug, Clone)]
pub(crate) struct CpuSnapshotRef {
    pub binding: QueryBinding,
    pub artifact_id: ArtifactId,
    pub byte_length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentCpu {
    pub(super) binding: QueryBinding,
    pub(super) artifact_id: ArtifactId,
    pub(super) byte_length: u64,
    pub(super) last_opened_unix_ms: u64,
}
pub(super) struct RecentCpuPage {
    pub(super) rows: Vec<RecentCpu>,
    pub(super) offset: usize,
    pub(super) scanned_sessions: usize,
    pub(super) total_sessions: usize,
}
pub(super) struct LoadedCpu {
    pub(super) session: CpuSession,
    pub(super) path: PathBuf,
    pub(super) display_label: String,
    pub(super) digest: SourceDigest,
    pub(super) byte_length: u64,
}

pub(super) fn comparison_rows(
    baseline: &mut CpuSession,
    current: &mut CpuSession,
    query: &Query,
) -> Result<Vec<CpuComparisonRow>, CpuError> {
    let baseline_rows = baseline
        .top_functions_sorted(
            query,
            TopSort::InclusiveWeight,
            true,
            0,
            aps_cpu::MAX_PAGE_SIZE,
        )
        .map_err(CpuError::Diagnostic)?
        .rows;
    let current_rows = current
        .top_functions_sorted(
            query,
            TopSort::InclusiveWeight,
            true,
            0,
            aps_cpu::MAX_PAGE_SIZE,
        )
        .map_err(CpuError::Diagnostic)?
        .rows;
    let mut merged: BTreeMap<(String, String), (u64, u64)> = BTreeMap::new();
    for row in baseline_rows {
        let key = (row.name, row.resource);
        merged.entry(key).or_default().0 = row.inclusive_weight;
    }
    for row in current_rows {
        let key = (row.name, row.resource);
        merged.entry(key).or_default().1 = row.inclusive_weight;
    }
    let mut rows = merged
        .into_iter()
        .map(|((name, resource), (baseline, current))| CpuComparisonRow {
            name,
            resource,
            baseline,
            current,
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        let left_delta = (i128::from(left.current) - i128::from(left.baseline)).abs();
        let right_delta = (i128::from(right.current) - i128::from(right.baseline)).abs();
        right_delta
            .cmp(&left_delta)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.resource.cmp(&right.resource))
    });
    rows.truncate(200);
    Ok(rows)
}

pub(super) type CpuOpenResult = (
    Arc<Mutex<CpuSession>>,
    Catalog,
    Query,
    QueryPage,
    Option<QueryBinding>,
    Option<CpuError>,
);

/// Payload classification of a picked CPU source.
///
/// The engine reports an unrecognized file as "invalid SIMPLEPERF magic", which
/// does not say what to import instead. Classifying by content first gives the
/// user an application-owned, localized message and still routes perf.data to
/// the converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CpuSourceKind {
    PerfData,
    Simpleperf,
    /// Firefox / Gecko Profiler v24 JSON profile, plain or gzip-wrapped.
    GeckoProfile,
    ZipArchive,
    Unknown,
}

/// The payload kind of a picked source, and whether the picked file is a gzip
/// wrapper around that payload.
///
/// A gzip-compressed CPU profile carries the same profile as the plain file, so
/// the import transparently decompresses the picked archive and then reuses the
/// existing perf.data conversion or SIMPLEPERF parsing route. Classification
/// peeks at the decompressed prefix; the picked name is never trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CpuSourceClass {
    pub(super) kind: CpuSourceKind,
    pub(super) gzip: bool,
}

impl CpuSourceClass {
    pub(super) const fn plain(kind: CpuSourceKind) -> Self {
        Self { kind, gzip: false }
    }
    pub(super) const fn gzip(kind: CpuSourceKind) -> Self {
        Self { kind, gzip: true }
    }
    /// None when the CPU workspace can import this source.
    pub(super) fn rejection(self) -> Option<CpuError> {
        match self.kind {
            CpuSourceKind::PerfData | CpuSourceKind::Simpleperf | CpuSourceKind::GeckoProfile => {
                None
            }
            CpuSourceKind::ZipArchive => {
                Some(CpuError::Local(TextKey::ProfilerCpuSourceZipArchive))
            }
            CpuSourceKind::Unknown => {
                Some(CpuError::Local(TextKey::ProfilerCpuSourceUnknownFormat))
            }
        }
    }
}

pub(super) fn classify_cpu_source(path: &Path) -> Result<CpuSourceClass, CpuError> {
    let mut buffer = vec![0u8; CPU_SOURCE_PROBE_BYTES];
    let read = read_cpu_source_prefix(path, &mut buffer)?;
    let prefix = &buffer[..read];
    if is_gzip(prefix) {
        // Look through the wrapper at the profile it transports. Only the profile
        // transports are decompressed; anything else inside the archive stays an
        // unclassified payload instead of becoming a second archive format the
        // CPU workspace pretends to support.
        let mut decompressed = vec![0u8; CPU_SOURCE_PROBE_BYTES];
        let read = read_cpu_source_gzip_prefix(path, &mut decompressed)?;
        let kind = match payload_kind(&decompressed[..read]) {
            Some(
                kind @ (CpuSourceKind::PerfData
                | CpuSourceKind::Simpleperf
                | CpuSourceKind::GeckoProfile),
            ) => kind,
            _ => CpuSourceKind::Unknown,
        };
        return Ok(CpuSourceClass::gzip(kind));
    }
    Ok(CpuSourceClass::plain(
        payload_kind(prefix).unwrap_or(CpuSourceKind::Unknown),
    ))
}

/// Payload magic of an uncompressed prefix. gzip is the only wrapper the CPU
/// workspace looks through, so it reports None here.
pub(super) fn payload_kind(prefix: &[u8]) -> Option<CpuSourceKind> {
    if is_perf_data(prefix) {
        Some(CpuSourceKind::PerfData)
    } else if prefix.starts_with(SIMPLEPERF_MAGIC) {
        Some(CpuSourceKind::Simpleperf)
    } else if aps_cpu::is_gecko_profile_prefix(prefix) {
        Some(CpuSourceKind::GeckoProfile)
    } else if prefix.starts_with(b"PK\x03\x04")
        || prefix.starts_with(b"PK\x05\x06")
        || prefix.starts_with(b"PK\x07\x08")
    {
        Some(CpuSourceKind::ZipArchive)
    } else {
        None
    }
}

pub(super) fn is_gzip(prefix: &[u8]) -> bool {
    prefix.starts_with(&[0x1f, 0x8b])
}

/// Current and legacy Linux perf.data magic, in either byte order.
pub(super) fn is_perf_data(prefix: &[u8]) -> bool {
    [b"PERFILE2", b"2ELIFREP", b"PERFFILE", b"ELIFFREP"]
        .iter()
        .any(|magic| prefix.starts_with(*magic))
}

pub(super) fn read_cpu_source_prefix(path: &Path, buffer: &mut [u8]) -> Result<usize, CpuError> {
    let mut file =
        File::open(path).map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed));
            }
        }
    }
    Ok(filled)
}

/// Read only the first decompressed bytes of a gzip wrapper, so classification
/// stays bounded by the prefix instead of materializing the whole payload. A
/// wrapper this reader cannot decode is reported as a decompression failure
/// rather than silently falling back to the unclassified-payload message.
pub(super) fn read_cpu_source_gzip_prefix(
    path: &Path,
    buffer: &mut [u8],
) -> Result<usize, CpuError> {
    let file =
        File::open(path).map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    let mut decoder = flate2::read::MultiGzDecoder::new(BufReader::new(file));
    let mut filled = 0;
    while filled < buffer.len() {
        match decoder.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(CpuError::Local(
                    TextKey::ProfilerCpuSourceGzipDecompressionFailed,
                ));
            }
        }
    }
    Ok(filled)
}

pub(super) const CPU_GZIP_CHUNK_BYTES: usize = 64 * 1024;

/// Decompress a gzip-wrapped profile into an owned scratch directory so the
/// existing perf.data conversion and SIMPLEPERF parsing routes can read it as a
/// regular file. The decompressed size is bounded independently of the picked
/// file because a small archive can expand far past the import limit; the guard
/// keeps the file alive for exactly as long as the import needs it and removes
/// the scratch directory afterwards.
pub(super) fn decompress_cpu_source(
    path: &Path,
    root: &Path,
    payload_limit: u64,
    cancelled: impl Fn() -> bool,
) -> Result<(TempWorkspace, PathBuf), CpuError> {
    let file =
        File::open(path).map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    let picked = file
        .metadata()
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    if !picked.is_file() || picked.len() > MAX_PERF_DATA_INPUT_BYTES {
        return Err(CpuError::Local(TextKey::ProfilerCpuSourceNotBoundedFile));
    }
    let workspace = TempWorkspace::create(root)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotLocationUnavailable))?;
    let target = workspace.path().join("decompressed.cpu-profile");
    let mut output = File::create(&target)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceGzipDecompressionFailed))?;
    let mut decoder = flate2::read::MultiGzDecoder::new(BufReader::new(file));
    let mut buffer = [0u8; CPU_GZIP_CHUNK_BYTES];
    let mut written = 0u64;
    loop {
        if cancelled() {
            return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
        }
        let read = match decoder.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => {
                return Err(CpuError::Local(
                    TextKey::ProfilerCpuSourceGzipDecompressionFailed,
                ));
            }
        };
        written = written
            .checked_add(read as u64)
            .filter(|total| *total <= payload_limit)
            .ok_or(CpuError::Local(TextKey::ProfilerCpuSourceGzipTooLarge))?;
        output
            .write_all(&buffer[..read])
            .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceGzipDecompressionFailed))?;
    }
    output
        .sync_all()
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceGzipDecompressionFailed))?;
    drop(output);
    Ok((workspace, target))
}

pub(super) fn resolve_simpleperf(explicit: Option<&Path>) -> Result<PathBuf, CpuError> {
    if let Some(path) = explicit {
        if !path.is_absolute() || !executable_file(path) {
            return Err(CpuError::Diagnostic(
                "Selected simpleperf must be an executable file picked by absolute path".into(),
            ));
        }
        return Ok(path.to_path_buf());
    }
    discover_simpleperf().ok_or_else(|| {
        CpuError::Diagnostic(
            "perf.data needs a compatible host simpleperf. Select it when importing the file, or set APS_SIMPLEPERF / ANDROID_NDK_HOME.".into(),
        )
    })
}

pub(super) fn load_perf_data_source(
    path: &Path,
    converter: &Path,
    snapshot_root: Option<&Path>,
    cancelled: impl Fn() -> bool,
) -> Result<LoadedCpu, CpuError> {
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    if !path.is_absolute() {
        return Err(CpuError::Local(TextKey::ProfilerCpuSourceAbsoluteRequired));
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceUnresolved))?;
    let before = std::fs::metadata(&canonical)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    if !before.is_file() || before.len() > MAX_PERF_DATA_INPUT_BYTES {
        return Err(CpuError::Diagnostic(
            "perf.data must be a regular file within 512 MiB".into(),
        ));
    }
    let Some(root) = snapshot_root else {
        return Err(CpuError::Diagnostic(
            "perf.data conversion requires the Rust snapshot location".into(),
        ));
    };
    let workspace = TempWorkspace::create(root).map_err(|_| {
        CpuError::Diagnostic("Cannot allocate a perf.data conversion workspace".into())
    })?;
    let output = workspace.path().join("converted.simpleperf.pb");
    let mut process = ProcessRequest::new(converter)
        .args(["report-sample", "--protobuf", "--show-callchain", "-i"])
        .arg(&canonical)
        .arg("-o")
        .arg(&output);
    process.timeout = PERF_DATA_CONVERSION_TIMEOUT;
    process.stdout_limit = 1024 * 1024;
    process.stderr_limit = 1024 * 1024;
    let token = CancellationToken::new();
    let result = ProcessRunner
        .run(&process, &token)
        .map_err(|error| CpuError::Diagnostic(format!("perf.data conversion failed: {error}")))?;
    if !result.status.success() {
        return Err(CpuError::Diagnostic(
            "simpleperf report-sample did not succeed; check the selected executable".into(),
        ));
    }
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let after = std::fs::metadata(&canonical)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceDisappeared))?;
    if !same_cpu_file(&before, &after) {
        return Err(CpuError::Diagnostic(
            "perf.data changed while it was being converted".into(),
        ));
    }
    let bytes = read_bounded_cpu_file(&output)?;
    if bytes.len() < 12 || &bytes[..10] != b"SIMPLEPERF" {
        return Err(CpuError::Diagnostic(
            "simpleperf did not produce a SIMPLEPERF protobuf stream".into(),
        ));
    }
    let digest =
        SourceDigest::hash_reader(Cursor::new(&bytes), aps_cpu::DEFAULT_INPUT_LIMIT as u64)?;
    let byte_length = bytes.len() as u64;
    let snapshot = persist_cpu_snapshot(root, &output, digest, byte_length)?;
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let session = CpuSession::open(&snapshot)?;
    Ok(LoadedCpu {
        session,
        path: snapshot,
        display_label: format!(
            "perf.data -> SIMPLEPERF protobuf via {}",
            converter.display()
        ),
        digest,
        byte_length,
    })
}

pub(super) fn load_cpu_source(
    path: &Path,
    recent: Option<&RecentCpu>,
    cancelled: impl Fn() -> bool,
) -> Result<LoadedCpu, CpuError> {
    load_cpu_source_with(path, recent, cancelled, || CpuSession::open(path))
}
pub(super) fn load_cpu_source_with(
    path: &Path,
    recent: Option<&RecentCpu>,
    cancelled: impl Fn() -> bool,
    parse: impl FnOnce() -> Result<CpuSession, String>,
) -> Result<LoadedCpu, CpuError> {
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    if !path.is_absolute() {
        return Err(CpuError::Local(TextKey::ProfilerCpuSourceAbsoluteRequired));
    }
    // Canonicalization is for transient identity comparison, not a saved path or
    // an authorization grant. Symlinks may be explicitly picked; their current
    // resolved target and content must stay unchanged over the import checks.
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceUnresolved))?;
    let before = std::fs::metadata(&canonical)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceInspectFailed))?;
    if !before.is_file() || before.len() > aps_cpu::DEFAULT_INPUT_LIMIT as u64 {
        return Err(CpuError::Local(TextKey::ProfilerCpuSourceNotBoundedFile));
    }
    let digest = SourceDigest::hash_file(&canonical, aps_cpu::DEFAULT_INPUT_LIMIT as u64)?;
    if let Some(recent) = recent
        && (digest != recent.binding.source_digest || before.len() != recent.byte_length)
    {
        return Err(CpuError::Local(
            TextKey::ProfilerCpuReselectedSourceMismatch,
        ));
    }
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let session = parse()?;
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let after_digest = SourceDigest::hash_file(path, aps_cpu::DEFAULT_INPUT_LIMIT as u64)?;
    let after = std::fs::metadata(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceDisappeared))?;
    let after_canonical = std::fs::canonicalize(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSourceDisappeared))?;
    if digest != after_digest || canonical != after_canonical || !same_cpu_file(&before, &after) {
        return Err(CpuError::Local(TextKey::ProfilerCpuSourceChanged));
    }
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    Ok(LoadedCpu {
        session,
        path: canonical.clone(),
        display_label: canonical.display().to_string(),
        digest,
        byte_length: before.len(),
    })
}

/// Load one picked source through the route its content classification chose.
///
/// A gzip wrapper is decompressed into the snapshot root first, so the profile
/// inside follows exactly the same bounded perf.data conversion or SIMPLEPERF
/// parsing path as a plain file. The durable identity is the profile's own
/// SHA-256 and byte length after decompression: re-picking the same archive
/// decompresses to the same bytes, while the extracted profile also matches.
pub(super) fn load_cpu_import(
    path: &Path,
    class: CpuSourceClass,
    converter: Option<&Path>,
    recent: Option<&RecentCpu>,
    snapshot_root: Option<&Path>,
    cancelled: impl Fn() -> bool,
) -> Result<LoadedCpu, CpuError> {
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let (source, _workspace, gzip_label) = if class.gzip {
        let root = snapshot_root.ok_or(CpuError::Local(
            TextKey::ProfilerCpuSnapshotLocationUnavailable,
        ))?;
        let payload_limit = match class.kind {
            CpuSourceKind::PerfData => MAX_PERF_DATA_INPUT_BYTES,
            CpuSourceKind::GeckoProfile => aps_cpu::MAX_GECKO_PROFILE_BYTES as u64,
            _ => aps_cpu::DEFAULT_INPUT_LIMIT as u64,
        };
        let (workspace, decompressed) =
            decompress_cpu_source(path, root, payload_limit, &cancelled)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gzip CPU profile".into());
        let label = match (class.kind, converter) {
            (CpuSourceKind::PerfData, Some(converter)) => format!(
                "{name} (gzip) -> SIMPLEPERF protobuf via {}",
                converter.display()
            ),
            (CpuSourceKind::GeckoProfile, _) => {
                format!("{name} (gzip) -> Gecko profile JSON")
            }
            _ => format!("{name} (gzip) -> SIMPLEPERF protobuf"),
        };
        (decompressed, Some(workspace), Some(label))
    } else {
        (path.to_path_buf(), None, None)
    };
    let mut loaded = if class.kind == CpuSourceKind::PerfData {
        let converter = converter.ok_or_else(|| {
            CpuError::Diagnostic("perf.data needs a compatible host simpleperf".into())
        })?;
        let loaded = load_perf_data_source(&source, converter, snapshot_root, &cancelled)?;
        if let Some(recent) = recent
            && (loaded.digest != recent.binding.source_digest
                || loaded.byte_length != recent.byte_length)
        {
            return Err(CpuError::Local(
                TextKey::ProfilerCpuReselectedSourceMismatch,
            ));
        }
        loaded
    } else {
        let mut loaded = load_cpu_source(&source, recent, &cancelled)?;
        if let Some(root) = snapshot_root {
            let snapshot =
                persist_cpu_snapshot(root, &loaded.path, loaded.digest, loaded.byte_length)?;
            // Gzip imports decompress into an owned scratch directory that is
            // removed as soon as loading finishes; keep package exports on the
            // durable snapshot bytes instead.
            loaded.session.rebind_path(snapshot);
        }
        loaded
    };
    match gzip_label {
        Some(label) => loaded.display_label = label,
        None if class.kind == CpuSourceKind::GeckoProfile => {
            loaded.display_label = format!("{} (Gecko profile JSON)", loaded.display_label);
        }
        None => {}
    }
    Ok(loaded)
}

pub(super) fn finish_cpu_open(
    loaded: LoadedCpu,
    metadata_path: Option<&Path>,
    recent: Option<&RecentCpu>,
    cancelled: impl Fn() -> bool,
) -> Result<CpuOpenResult, CpuError> {
    let mut session = loaded.session;
    let catalog = Catalog {
        summary: session.summary().clone(),
        threads: session.threads().to_vec(),
        events: session.events().to_vec(),
        source_label: loaded.display_label,
        source_digest: loaded.digest,
        byte_length: loaded.byte_length,
    };
    let query = Query {
        limit: PAGE_SIZE,
        ..Default::default()
    };
    let page = session.query(&query)?;
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    // SQLite failure never discards a successfully decoded local file. A
    // committed record may remain if Close races the final commit; the UI
    // generation guard still prevents stale publication.
    let (association, metadata_error) = match metadata_path {
        Some(path) => match associate_cpu(path, loaded.digest, loaded.byte_length, recent) {
            Ok(binding) => (Some(binding), None),
            Err(error) => (None, Some(error)),
        },
        None => (
            None,
            Some(CpuError::Local(TextKey::ProfilerCpuMemoryOnlyImport)),
        ),
    };
    Ok((
        Arc::new(Mutex::new(session)),
        catalog,
        query,
        page,
        association,
        metadata_error,
    ))
}

pub(crate) fn cpu_snapshot_path(root: &Path, digest: SourceDigest) -> Result<PathBuf, CpuError> {
    if !root.is_absolute() {
        return Err(CpuError::Local(
            TextKey::ProfilerCpuSnapshotRootAbsoluteRequired,
        ));
    }
    match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(CpuError::Local(TextKey::ProfilerCpuSnapshotRootInvalid));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(CpuError::Local(
                TextKey::ProfilerCpuSnapshotRootInspectFailed,
            ));
        }
    }
    Ok(root.join(format!("{}.simpleperf.pb", digest.to_hex())))
}

pub(super) fn read_bounded_cpu_file(path: &Path) -> Result<Vec<u8>, CpuError> {
    let mut file =
        File::open(path).map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotOpenFailed))?;
    let before = file
        .metadata()
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotInspectFailed))?;
    if !before.is_file() || before.len() > aps_cpu::DEFAULT_INPUT_LIMIT as u64 {
        return Err(CpuError::Local(TextKey::ProfilerCpuSnapshotSourceInvalid));
    }
    let mut bytes = Vec::with_capacity(before.len().min(1024 * 1024) as usize);
    (&mut file)
        .take(aps_cpu::DEFAULT_INPUT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotReadFailed))?;
    if bytes.len() > aps_cpu::DEFAULT_INPUT_LIMIT {
        return Err(CpuError::Local(TextKey::ProfilerCpuSnapshotTooLarge));
    }
    let after = file
        .metadata()
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotReinspectFailed))?;
    if !same_cpu_file(&before, &after) || bytes.len() as u64 != before.len() {
        return Err(CpuError::Local(TextKey::ProfilerCpuSnapshotChanged));
    }
    Ok(bytes)
}

pub(super) fn persist_cpu_snapshot(
    root: &Path,
    source: &Path,
    digest: SourceDigest,
    byte_length: u64,
) -> Result<PathBuf, CpuError> {
    let target = cpu_snapshot_path(root, digest)?;
    let bytes = read_bounded_cpu_file(source)?;
    if bytes.len() as u64 != byte_length
        || SourceDigest::hash_reader(Cursor::new(&bytes), aps_cpu::DEFAULT_INPUT_LIMIT as u64)?
            != digest
    {
        return Err(CpuError::Local(TextKey::ProfilerCpuSnapshotBytesChanged));
    }
    aps_platform::atomic_write(&target, &bytes)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSnapshotPersistFailed))?;
    validate_cpu_snapshot(&target, digest, byte_length)?;
    Ok(target)
}

pub(super) fn validate_cpu_snapshot(
    path: &Path,
    digest: SourceDigest,
    byte_length: u64,
) -> Result<(), CpuError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuSavedSnapshotMissing))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() != byte_length {
        return Err(CpuError::Local(TextKey::ProfilerCpuSavedSnapshotInvalid));
    }
    if SourceDigest::hash_file(path, aps_cpu::DEFAULT_INPUT_LIMIT as u64)? != digest {
        return Err(CpuError::Local(
            TextKey::ProfilerCpuSavedSnapshotDigestMismatch,
        ));
    }
    Ok(())
}

pub(super) fn load_cpu_snapshot(
    root: &Path,
    recent: &RecentCpu,
    cancelled: impl Fn() -> bool,
) -> Result<LoadedCpu, CpuError> {
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    let path = cpu_snapshot_path(root, recent.binding.source_digest)?;
    validate_cpu_snapshot(&path, recent.binding.source_digest, recent.byte_length)?;
    let session = CpuSession::open(&path)?;
    validate_cpu_snapshot(&path, recent.binding.source_digest, recent.byte_length)?;
    if cancelled() {
        return Err(CpuError::Local(TextKey::ProfilerCpuImportClosed));
    }
    Ok(LoadedCpu {
        session,
        path,
        display_label: format!("Rust-owned CPU snapshot · {}", recent.binding.source_digest),
        digest: recent.binding.source_digest,
        byte_length: recent.byte_length,
    })
}

pub(super) fn same_cpu_file(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    if !after.is_file()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || before.created().ok() != after.created().ok()
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return false;
        }
    }
    true
}

pub(super) fn write_new_export(path: &Path, bytes: &[u8]) -> Result<(), CpuError> {
    if !path.is_absolute() || bytes.len() > aps_cpu::MAX_FIREFOX_BYTES {
        return Err(CpuError::Local(
            TextKey::ProfilerCpuExportDestinationInvalid,
        ));
    }
    write_new_blob(path, bytes)
}

pub(super) fn write_new_blob(path: &Path, bytes: &[u8]) -> Result<(), CpuError> {
    if !path.is_absolute() {
        return Err(CpuError::Local(
            TextKey::ProfilerCpuExportDestinationInvalid,
        ));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuExportCreateFailed))?;
    if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(CpuError::Local(
            TextKey::ProfilerCpuFirefoxExportWriteFailed,
        ));
    }
    Ok(())
}

pub(crate) fn cpu_artifact(
    digest: SourceDigest,
    byte_length: u64,
) -> Result<CaptureArtifact, String> {
    let hex = digest.to_hex();
    CaptureArtifact::new(CaptureArtifact {
        id: ArtifactId::new(format!("cpu-artifact-v1:{hex}"))?,
        source_digest: digest,
        byte_length,
        media_type: CPU_MEDIA_TYPE.into(),
        provenance: Provenance::new(
            "Unknown producer of imported SIMPLEPERF stream",
            vec![ProvenanceStep::new(
                ProvenanceAction::Import,
                "aps-rust-desktop:cpu-import:v1",
                Some(digest),
                digest,
            )?],
        )?,
        capabilities: Capabilities::new([CapabilityId::new("cpu.simpleperf-protobuf")?])?,
        completeness: ArtifactCompleteness::unknown(
            "Offline stream import does not establish device capture completeness or method durations",
        )?,
        clock: ClockDomain::new(
            ClockDomainId::new(format!("cpu-trace:{hex}"))?,
            ClockKind::Trace,
            format!("sha256:{hex}; producer clock epoch unverified"),
        )?,
        device: None,
        process: None,
    })
}
pub(super) fn cpu_session_id(digest: SourceDigest) -> Result<ProfilerSessionId, String> {
    ProfilerSessionId::new(format!("{CPU_SESSION_PREFIX}{}", digest.to_hex()))
}
pub(super) fn cpu_label(digest: SourceDigest) -> String {
    format!("CPU import · {}", &digest.to_hex()[..16])
}
pub(super) fn unix_ms() -> Result<u64, CpuError> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| CpuError::Local(TextKey::ProfilerCpuClockBeforeEpoch))?
            .as_millis(),
    )
    .map_err(|_| CpuError::Local(TextKey::ProfilerCpuTimestampOverflow))
}
pub(super) fn ensure_cpu_metadata_parent(path: &Path) -> Result<(), CpuError> {
    if !path.is_absolute()
        || path.file_name().and_then(|name| name.to_str()) != Some(aps_storage::DATABASE_FILE_NAME)
    {
        return Err(CpuError::Local(TextKey::ProfilerCpuMetadataPathInvalid));
    }
    let parent = path
        .parent()
        .ok_or(CpuError::Local(TextKey::ProfilerCpuMetadataParentRequired))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(parent)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuMetadataDirectoryCreateFailed))?;
    let metadata = std::fs::symlink_metadata(parent)
        .map_err(|_| CpuError::Local(TextKey::ProfilerCpuMetadataDirectoryInspectFailed))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(CpuError::Local(TextKey::ProfilerCpuMetadataParentInvalid));
    }
    Ok(())
}
pub(crate) fn validate_cpu_session(
    session: &StoredSession,
    digest: SourceDigest,
    artifact_id: &ArtifactId,
) -> Result<(), CpuError> {
    if session.id != cpu_session_id(digest)?
        || session.artifact_ids.as_slice() != [artifact_id.clone()]
        || session.device_id.is_some()
        || session.process_identity.is_some()
        || session.label != cpu_label(digest)
    {
        return Err(CpuError::Local(TextKey::ProfilerCpuSavedSessionInvalid));
    }
    Ok(())
}
pub(super) fn associate_cpu(
    path: &Path,
    digest: SourceDigest,
    byte_length: u64,
    recent: Option<&RecentCpu>,
) -> Result<QueryBinding, CpuError> {
    ensure_cpu_metadata_parent(path)?;
    let now = unix_ms()?;
    let artifact = cpu_artifact(digest, byte_length)?;
    let id = cpu_session_id(digest)?;
    let mut storage = Storage::open(path)?;
    // put_artifact is idempotent only for an identical immutable metadata
    // document. It rejects a reused identity with altered content/provenance.
    storage.put_artifact(&artifact, now)?;
    let expected_generation = if let Some(existing) = storage.session(&id)? {
        validate_cpu_session(&existing, digest, &artifact.id)?;
        if let Some(recent) = recent
            && (existing.generation != recent.binding.generation
                || recent.binding.session_id != id
                || recent.binding.source_digest != digest
                || recent.artifact_id != artifact.id
                || recent.byte_length != byte_length)
        {
            return Err(CpuError::Local(TextKey::ProfilerCpuSavedAssociationChanged));
        }
        existing.generation
    } else {
        if recent.is_some() {
            return Err(CpuError::Local(TextKey::ProfilerCpuSavedSessionRemoved));
        }
        let mut session = ProfilerSession::new(id.clone());
        session.artifacts.push(artifact.id.clone());
        storage.create_session(&session, &cpu_label(digest), now)?;
        0
    };
    let next = expected_generation
        .checked_add(1)
        .filter(|value| *value <= i64::MAX as u64)
        .ok_or(CpuError::Local(TextKey::ProfilerCpuGenerationExhausted))?;
    storage.open_session(&id, expected_generation, now)?;
    storage.advance_generation(&id, expected_generation, next)?;
    let binding = QueryBinding {
        session_id: id,
        generation: next,
        source_digest: digest,
    };
    storage.validate_binding(&binding)?;
    Ok(binding)
}
pub(super) fn validate_recent(path: &Path, recent: &RecentCpu) -> Result<(), CpuError> {
    // Do not create a replacement database if saved state was removed.
    if !path.exists() {
        return Err(CpuError::Local(TextKey::ProfilerCpuDatabaseMissing));
    }
    let storage = Storage::open(path)?;
    storage.validate_binding(&recent.binding)?;
    let session = storage
        .session(&recent.binding.session_id)?
        .ok_or(CpuError::Local(TextKey::ProfilerCpuSavedSessionMissing))?;
    validate_cpu_session(&session, recent.binding.source_digest, &recent.artifact_id)?;
    if session.generation != recent.binding.generation {
        return Err(CpuError::Local(TextKey::ProfilerCpuGenerationStale));
    }
    let artifact = storage
        .artifact(&recent.artifact_id)?
        .ok_or(CpuError::Local(TextKey::ProfilerCpuSavedArtifactMissing))?;
    if artifact.source_digest != recent.binding.source_digest
        || artifact.byte_length != recent.byte_length
        || artifact.media_type != CPU_MEDIA_TYPE
    {
        return Err(CpuError::Local(TextKey::ProfilerCpuSavedSourceInconsistent));
    }
    Ok(())
}
pub(super) fn recent_cpu(path: &Path, offset: usize) -> Result<RecentCpuPage, CpuError> {
    // Explicit refresh only. Merely constructing the view neither creates a
    // database nor reads persisted source files or automatically imports one.
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecentCpuPage {
                rows: Vec::new(),
                offset,
                scanned_sessions: 0,
                total_sessions: 0,
            });
        }
        Err(_) => return Err(CpuError::Local(TextKey::ProfilerCpuDatabaseInspectFailed)),
        Ok(_) => {}
    }
    let storage = Storage::open(path)?;
    let page = storage.list_sessions(PageRequest {
        offset,
        limit: RECENT_PAGE_SIZE,
    })?;
    let mut rows = Vec::new();
    for summary in &page.rows {
        if !summary.id.as_str().starts_with(CPU_SESSION_PREFIX) {
            continue;
        }
        let session = storage
            .session(&summary.id)?
            .ok_or(CpuError::Local(TextKey::ProfilerCpuRecentSessionChanged))?;
        if session.generation != summary.generation || session.artifact_ids.len() != 1 {
            return Err(CpuError::Local(TextKey::ProfilerCpuRecentReferencesChanged));
        }
        let artifact_id = session.artifact_ids[0].clone();
        let artifact = storage
            .artifact(&artifact_id)?
            .ok_or(CpuError::Local(TextKey::ProfilerCpuRecentArtifactMissing))?;
        if artifact.media_type != CPU_MEDIA_TYPE {
            return Err(CpuError::Local(
                TextKey::ProfilerCpuRecentArtifactTypeMismatch,
            ));
        }
        let expected = cpu_artifact(artifact.source_digest, artifact.byte_length)?;
        if artifact_id != expected.id {
            return Err(CpuError::Local(
                TextKey::ProfilerCpuRecentArtifactInconsistent,
            ));
        }
        validate_cpu_session(&session, artifact.source_digest, &artifact_id)?;
        let binding = QueryBinding {
            session_id: session.id,
            generation: session.generation,
            source_digest: artifact.source_digest,
        };
        storage.validate_binding(&binding)?;
        rows.push(RecentCpu {
            binding,
            artifact_id,
            byte_length: artifact.byte_length,
            last_opened_unix_ms: session.last_opened_unix_ms,
        });
    }
    Ok(RecentCpuPage {
        rows,
        offset: page.offset,
        scanned_sessions: page.rows.len(),
        total_sessions: page.total,
    })
}
pub(super) fn check_cpu_binding(
    path: Option<&Path>,
    binding: Option<QueryBinding>,
) -> Option<Result<QueryBinding, CpuError>> {
    binding.map(|binding| {
        let path = path.ok_or(CpuError::Local(
            TextKey::ProfilerCpuMetadataLocationUnavailable,
        ))?;
        if !path.exists() {
            return Err(CpuError::Local(TextKey::ProfilerCpuMetadataDisappeared));
        }
        let storage = Storage::open(path)?;
        storage.validate_binding(&binding)?;
        Ok(binding)
    })
}
