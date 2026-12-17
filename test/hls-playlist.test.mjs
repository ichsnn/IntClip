import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { parseMediaPlaylist, parseVariants, qualityLabel } from "../hls-playlist.mjs";

const expected = JSON.parse(await readFile(new URL("../fixtures/hls/parity.json", import.meta.url), "utf8"));
const master = await readFile(new URL("../fixtures/hls/master-audio.m3u8", import.meta.url), "utf8");
const mediaText = await readFile(new URL("../fixtures/hls/media-fmp4.m3u8", import.meta.url), "utf8");

test("Node master parsing matches the shared Rust parity fixture", () => {
  const variants = parseVariants(master, "https://fixtures.example/master-audio.m3u8");
  const qualities = variants.map(({ id, bandwidth, width, height }) => ({
    id,
    label: qualityLabel({ bandwidth, width, height }),
    bandwidth,
    width,
    height
  }));
  assert.deepEqual(qualities, expected.master.qualities);
  assert.equal(variants[0].id, expected.master.selectedId);
  assert.equal(new URL(variants[0].audioUrl).pathname.split("/").at(-1), expected.master.defaultAudioUri);
});

test("Node fMP4 parsing matches the shared Rust parity fixture", () => {
  const media = parseMediaPlaylist(mediaText, "https://fixtures.example/media-fmp4.m3u8", "video");
  assert.deepEqual({
    container: media.container,
    initSegment: new URL(media.initSegmentUrl).pathname.split("/").at(-1),
    segments: media.segments.map(uri => new URL(uri).pathname.split("/").at(-1)),
    hasEndList: media.hasEndList
  }, expected.media);
});

test("Node parser errors match shared error fixtures", () => {
  for (const item of expected.errors) {
    const parse = item.operation === "variants"
      ? () => parseVariants(item.playlist, "https://fixtures.example/master.m3u8")
      : () => parseMediaPlaylist(item.playlist, "https://fixtures.example/media.m3u8", "video");
    assert.throws(parse, error => error.message === item.message, item.message);
  }
});
