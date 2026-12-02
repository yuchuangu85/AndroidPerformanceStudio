package com.aps.memorylivefixture;

import java.nio.charset.StandardCharsets;
import java.util.Iterator;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import shark.HeapAnalysisSuccess;
import shark.Leak;
import shark.LeakTrace;
import shark.LeakTraceObject;
import shark.LeakTraceReference;

/** Projects public 2.14 result types into APS's bounded offline interchange. */
final class SharkProjection {
    // Keep the repeated heartbeat inexpensive, well under APS's 1 MiB limit.
    private static final int MAX_REPORT_BYTES = 64 * 1024;
    private static final int MAX_FINDINGS = 200;
    private static final int MAX_CHAIN_NODES = 16;
    private static final int MAX_LABEL_BYTES = 512;

    private SharkProjection() {
    }

    static String report(HeapAnalysisSuccess analysis) throws JSONException {
        long total = 0;
        boolean chainsTruncated = false;
        int remaining = MAX_REPORT_BYTES - 512; // fixed envelope and counters
        JSONArray findings = new JSONArray();
        Iterator<Leak> groups = analysis.getAllLeaks().iterator();
        while (groups.hasNext()) {
            Leak group = groups.next();
            List<LeakTrace> traces = group.getLeakTraces();
            total += traces.size();
            if (findings.length() >= MAX_FINDINGS || !safeLabel(group.getSignature())) {
                continue;
            }
            for (LeakTrace trace : traces) {
                if (findings.length() >= MAX_FINDINGS) {
                    break;
                }
                if (!safeLabel(trace.getLeakingObject().getClassName())) {
                    continue;
                }
                JSONArray chain = chain(trace);
                Integer retained = trace.getRetainedHeapByteSize();
                JSONObject finding = new JSONObject()
                        .put("signature", group.getSignature())
                        .put("className", trace.getLeakingObject().getClassName())
                        .put("retainedBytes", retained == null || retained < 0
                                ? JSONObject.NULL : retained)
                        .put("chain", chain);
                int bytes = finding.toString().getBytes(StandardCharsets.UTF_8).length + 1;
                if (bytes <= remaining) {
                    remaining -= bytes;
                    findings.put(finding);
                    chainsTruncated |= chain.length() <= trace.getReferencePath().size();
                }
            }
        }
        String report = new JSONObject()
                .put("format", "aps-shark-report")
                .put("schemaVersion", 1)
                .put("producer", "Shark")
                .put("producerVersion", "2.14")
                .put("coverage", new JSONObject()
                        .put("findingsTotal", total)
                        .put("findingsIncluded", findings.length())
                        .put("chainsTruncated", chainsTruncated))
                .put("findings", findings)
                .toString();
        if (report.getBytes(StandardCharsets.UTF_8).length > MAX_REPORT_BYTES) {
            throw new JSONException("Shark report exceeded the live bridge budget");
        }
        return report;
    }

    private static JSONArray chain(LeakTrace trace) throws JSONException {
        JSONArray chain = new JSONArray();
        List<LeakTraceReference> path = trace.getReferencePath();
        String inboundField = null;
        for (int i = 0; i <= path.size() && i < MAX_CHAIN_NODES; i++) {
            LeakTraceObject object = i < path.size()
                    ? path.get(i).getOriginObject() : trace.getLeakingObject();
            if (!safeLabel(object.getClassName()) ||
                    (inboundField != null && !safeLabel(inboundField))) {
                break;
            }
            chain.put(new JSONObject()
                    .put("className", object.getClassName())
                    .put("nodeKind", i == 0 ? "GC_ROOT:" + trace.getGcRootType().name()
                            : object.getType().name())
                    .put("fieldName", inboundField == null ? JSONObject.NULL : inboundField));
            if (i < path.size()) {
                inboundField = path.get(i).getReferenceName();
            }
        }
        return chain;
    }

    private static boolean safeLabel(String value) {
        return !value.trim().isEmpty()
                && value.getBytes(StandardCharsets.UTF_8).length <= MAX_LABEL_BYTES
                && value.codePoints().noneMatch(ch -> Character.isISOControl(ch)
                        || ch == 0x061c || (ch >= 0x200b && ch <= 0x200f)
                        || (ch >= 0x2028 && ch <= 0x202e) || (ch >= 0x2060 && ch <= 0x206f)
                        || ch == 0xfeff || (ch >= 0xd800 && ch <= 0xdfff));
    }
}
