export const JOB_SCHEMA_VERSION = 1;

/** Normalize legacy job records in memory. Safe to call repeatedly. */
export function migrateJobMetadata(record) {
  if (!record || typeof record !== "object" || Array.isArray(record)) {
    throw new TypeError("Job metadata must be a JSON object.");
  }
  const version = record.schemaVersion ?? 0;
  if (!Number.isInteger(version) || version < 0) {
    throw new Error("Job metadata has an invalid schemaVersion.");
  }
  if (version > JOB_SCHEMA_VERSION) {
    throw new Error(`Job metadata schema ${version} is newer than supported schema ${JOB_SCHEMA_VERSION}.`);
  }

  let migrated = { ...record };
  if (version === 0) {
    migrated = {
      ...migrated,
      schemaVersion: 1,
      sourceType: migrated.sourceType || "hls"
    };
    if (!migrated.output && (migrated.fileUrl || migrated.fileSize != null)) {
      migrated.output = {
        ...(migrated.fileUrl ? { url: migrated.fileUrl } : {}),
        ...(migrated.fileSize != null ? { sizeBytes: migrated.fileSize } : {})
      };
    }
  }
  return migrated;
}
