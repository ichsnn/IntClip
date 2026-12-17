import test from "node:test";
import assert from "node:assert/strict";
import { JOB_SCHEMA_VERSION, migrateJobMetadata } from "../job-metadata.mjs";

test("migrates legacy HLS job metadata and output fields", () => {
  const legacy = {
    id: "legacy-job", status: "completed", phase: "completed", fileName: "clip.mp4",
    fileUrl: "/files/legacy-job", fileSize: 1024, sourceUrl: "https://example.test/master.m3u8"
  };
  const migrated = migrateJobMetadata(legacy);
  assert.equal(migrated.schemaVersion, JOB_SCHEMA_VERSION);
  assert.equal(migrated.sourceType, "hls");
  assert.deepEqual(migrated.output, { url: "/files/legacy-job", sizeBytes: 1024 });
  assert.equal(migrated.sourceUrl, legacy.sourceUrl);
});

test("migration is idempotent and preserves unknown fields", () => {
  const once = migrateJobMetadata({ id: "job", customField: "preserve" });
  const twice = migrateJobMetadata(once);
  assert.deepEqual(twice, once);
});

test("rejects future schema versions without modifying the input", () => {
  const future = { schemaVersion: JOB_SCHEMA_VERSION + 1, id: "future" };
  assert.throws(() => migrateJobMetadata(future), /newer than supported/);
  assert.equal(future.schemaVersion, JOB_SCHEMA_VERSION + 1);
});

test("rejects malformed job records", () => {
  assert.throws(() => migrateJobMetadata(null), /JSON object/);
  assert.throws(() => migrateJobMetadata({ schemaVersion: -1 }), /invalid schemaVersion/);
});
