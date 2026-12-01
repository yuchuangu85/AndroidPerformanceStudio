//! Windows capture integrity: use the pinned CLI's multi-statement CSV output
//! instead of loading the same trace into a separate process for each check.

use super::*;

const MAX_QUERIES: usize = 64;
const MAX_SQL_BYTES: usize = 16 * 1024;
const MAX_BATCH_ROWS: usize = 128;

impl TraceProcessor {
    /// Execute a small batch of fixed, read-only diagnostics in one process.
    /// Bind the results to the digest expected by the capture integrity report.
    pub fn diagnostics_one_shot(
        &self,
        trace_path: &Path,
        expected_digest: SourceDigest,
        queries: &[DiagnosticQuery],
        cancel: &CancellationToken,
    ) -> Result<Vec<DiagnosticResult>, PerfettoError> {
        check_cancel(cancel)?;
        if queries.is_empty() || queries.len() > MAX_QUERIES {
            return Err(PerfettoError::InvalidResult);
        }
        let mut sql = String::new();
        for query in queries {
            if sql.len() + query.sql.len() + 2 > MAX_SQL_BYTES {
                return Err(PerfettoError::OutputLimit);
            }
            sql.push_str(query.sql.trim_end().trim_end_matches(';'));
            sql.push_str(";\n");
        }

        let path = trace_path
            .canonicalize()
            .map_err(|_| PerfettoError::InvalidTrace)?;
        let source = SourceStamp::read(&path)?;
        let digest = SourceDigest::hash_file(&path, MAX_TRACE_BYTES)
            .map_err(|_| PerfettoError::InvalidTrace)?;
        if digest != expected_digest || SourceStamp::read(&path)? != source {
            return Err(PerfettoError::SourceChanged);
        }
        self.check(cancel)?;
        let mut request = ProcessRequest::new(&self.path)
            .args(["query", "--format", "csv", "--no-agent", "--quiet"])
            .arg(&path)
            .arg(sql);
        request.env_clear = true;
        request.timeout = QUERY_TIMEOUT;
        request.stdout_limit = MAX_OUTPUT_BYTES;
        request.stderr_limit = MAX_STDERR_BYTES;
        let output = ProcessRunner.run(&request, cancel)?;
        if !output.status.success() {
            return Err(PerfettoError::ProcessFailed);
        }
        check_cancel(cancel)?;
        if SourceStamp::read(&path).map_err(|_| PerfettoError::SourceChanged)? != source {
            return Err(PerfettoError::SourceChanged);
        }
        decode(&output.stdout, queries)
    }
}

fn decode(
    bytes: &[u8],
    queries: &[DiagnosticQuery],
) -> Result<Vec<DiagnosticResult>, PerfettoError> {
    let records = csv::parse_batch(bytes, MAX_BATCH_ROWS)?;
    let mut tables = records.split(|row| row.is_empty());
    let mut results = Vec::with_capacity(queries.len());
    for query in queries {
        let Some([columns, rows @ ..]) = tables.next() else {
            return Err(PerfettoError::InvalidResult);
        };
        if columns != query.columns || rows.iter().any(|row| row.len() != columns.len()) {
            return Err(PerfettoError::InvalidResult);
        }
        results.push(
            RawTable {
                columns: columns.clone(),
                rows: rows.to_vec(),
            }
            .into_diagnostic(query),
        );
    }
    if tables.next().is_some() {
        return Err(PerfettoError::InvalidResult);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: DiagnosticQuery = DiagnosticQuery {
        id: "test_first",
        category: DiagnosticCategory::Runtime,
        title: "first",
        description: "batch test",
        columns: &["one"],
        sql: "SELECT 1 AS one",
    };
    const SECOND: DiagnosticQuery = DiagnosticQuery {
        id: "test_second",
        columns: &["two"],
        sql: "SELECT 2 AS two WHERE 0",
        ..FIRST
    };

    #[test]
    fn crlf_separators_preserve_empty_tables_cells_and_multiline_text() {
        let bytes = b"\"one\"\r\n\"\"\r\n\"first\r\n\r\nlast\"\r\n\"[NULL]\"\r\n\r\n\"two\"\r\n";
        let results = decode(bytes, &[FIRST, SECOND]).unwrap();
        assert_eq!(
            results[0].rows,
            vec![
                vec![Some(String::new())],
                vec![Some("first\r\n\r\nlast".into())],
                vec![None]
            ]
        );
        assert!(results[1].rows.is_empty());
    }

    #[test]
    fn wrong_missing_or_extra_tables_are_rejected() {
        for bytes in [
            b"one\n1\n".as_slice(),
            b"one\n\nx\n",
            b"one\n\ntwo\n\nthree\n",
            b"one\n1,2\n\ntwo\n",
        ] {
            assert!(matches!(
                decode(bytes, &[FIRST, SECOND]),
                Err(PerfettoError::InvalidResult)
            ));
        }
    }

    #[test]
    fn native_pinned_tool_returns_separate_tables_from_one_query_process() {
        let Some(binary) = std::env::var_os("APS_TEST_WINDOWS_TRACE_PROCESSOR") else {
            eprintln!("skipping native Windows batch: no pinned tool path supplied");
            return;
        };
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic-empty.pftrace");
        let digest = SourceDigest::hash_file(&path, MAX_TRACE_BYTES).unwrap();
        let cancel = CancellationToken::new();
        let tool = TraceProcessor::from_verified_path(Path::new(&binary), &cancel).unwrap();
        let out = tool
            .diagnostics_one_shot(&path, digest, &[FIRST, SECOND], &cancel)
            .unwrap();
        assert_eq!(out[0].rows, vec![vec![Some("1".into())]]);
        assert!(out[1].rows.is_empty());
        let other_digest = SourceDigest::hash_reader(&b"other"[..], 100).unwrap();
        assert!(matches!(
            tool.diagnostics_one_shot(&path, other_digest, &[FIRST], &cancel),
            Err(PerfettoError::SourceChanged)
        ));
        cancel.cancel();
        assert!(matches!(
            tool.diagnostics_one_shot(&path, digest, &[FIRST], &cancel),
            Err(PerfettoError::Cancelled)
        ));
    }
}
