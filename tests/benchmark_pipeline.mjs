// Correctness and PX01 metric schema verification for `benchmarks/pipeline` (PX13).
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { platform, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { readRecords } from "../benchmarks/metrics.mjs";
import {
  ALL_WORKLOADS,
  DEFAULT_WORKERS,
  computeChannelTransferOracle,
  computeLogAggregateOracle,
  generateLog,
  parseArguments,
  renderMarkdownReport,
  runPipelineBenchmark,
} from "../benchmarks/run-pipeline.mjs";

const compiler = process.argv[2] ? resolve(process.argv[2]) : undefined;

// 1. Deterministic log generation and independent reference oracles.
const logA = generateLog(4096);
const logB = generateLog(4096);
assert.ok(logA.equals(logB), "pipeline log generator must be deterministic");
assert.ok(logA.length >= 4096);

// Hand-verified 3-line log:
//   user 0: 100 + 250 = 350 -> (0 + 1) * 350 = 350
//   user 4: 500             -> (4 + 1) * 500 = 2500
//   total = 2850
assert.equal(computeLogAggregateOracle(Buffer.from("0,200,100\n4,500,500\n0,404,250\n", "ascii")), 2850n);

// Hand-verified channel_transfer for count = 3:
//   x = 0: 1013904223
//   x = 1: (1664525 + 1013904223) & 0x7fffffff = 1015568748
//   x = 2: (3329050 + 1013904223) & 0x7fffffff = 1017233273
assert.equal(computeChannelTransferOracle(3), 1013904223n + 1015568748n + 1017233273n);

// 2. Quick end-to-end verification across all available languages, 3 workloads, and 3 worker counts (1, 4, 8).
const tmp = mkdtempSync(join(tmpdir(), "tsuzuri-test-pipeline-"));
try {
  const metricsDir = join(tmp, "pipeline-smoke");
  const args = [
    ...(compiler ? [compiler] : []),
    "--quick",
    "--workers",
    DEFAULT_WORKERS.join(","),
    "--metrics",
    metricsDir,
  ];
  const opts = parseArguments(args);
  const report = runPipelineBenchmark(opts);
  const ranLangs = Object.keys(report.results);
  assert.ok(ranLangs.includes("tsuzuri"), "Tsuzuri implementation must be executed");

  const expectedTransfer = report.input.checksums.channel_transfer;
  const expectedLog = report.input.checksums.log_aggregate;
  assert.equal(report.input.checksums.shared_table, expectedLog);

  for (const lang of ranLangs) {
    for (const w of DEFAULT_WORKERS) {
      const key = `w${w}`;
      assert.equal(
        report.results[lang].workloads.channel_transfer[key].checksum,
        expectedTransfer,
        `${lang}/channel_transfer/${key} checksum mismatch`,
      );
      assert.equal(
        report.results[lang].workloads.log_aggregate[key].checksum,
        expectedLog,
        `${lang}/log_aggregate/${key} checksum mismatch`,
      );
      assert.equal(
        report.results[lang].workloads.shared_table[key].checksum,
        expectedLog,
        `${lang}/shared_table/${key} checksum must match log_aggregate`,
      );
    }
  }

  const md = renderMarkdownReport(report);
  for (const workload of ALL_WORKLOADS) {
    assert.ok(md.includes(workload), `markdown report missing ${workload}`);
  }
  assert.ok(!md.includes("NaN") && !md.includes("undefined"), "markdown report contains invalid values");

  const records = readRecords(metricsDir);
  const expectTimeMetrics = ["darwin", "linux"].includes(platform());
  for (const lang of ranLangs) {
    for (const workload of ALL_WORKLOADS) {
      for (const w of DEFAULT_WORKERS) {
        const variant = `w${w}`;
        assert.ok(
          records.some((r) => r.suite === "pipeline" && r.workload === workload && r.language === lang && r.variant === variant && r.metric === "wall_time"),
          `missing wall_time record for ${lang}/${workload}/${variant}`,
        );
        if (expectTimeMetrics) {
          assert.ok(
            records.some((r) => r.suite === "pipeline" && r.workload === workload && r.language === lang && r.variant === variant && r.metric === "cpu_time"),
            `missing cpu_time record for ${lang}/${workload}/${variant}`,
          );
          assert.ok(
            records.some((r) => r.suite === "pipeline" && r.workload === workload && r.language === lang && r.variant === variant && r.metric === "peak_rss"),
            `missing peak_rss record for ${lang}/${workload}/${variant}`,
          );
        }
      }
    }
  }

  console.log(`benchmark_pipeline: all checks passed (${ranLangs.join(", ")}; ${records.length} metric records)`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
