function parseAttributeList(raw) {
  const attributes = {};
  const matcher = /([A-Z0-9-]+)=("[^"]*"|[^,]*)/gi;
  for (const match of raw.matchAll(matcher)) {
    attributes[match[1].toUpperCase()] = match[2].replace(/^"|"$/g, "");
  }
  return attributes;
}

export function validateM3u8Header(text) {
  const first = text.split(/\r?\n/).map(line => line.trim()).find(Boolean);
  if (first !== "#EXTM3U") throw new Error("Playlist M3U8 tidak valid.");
}

function validateUnsupportedTags(text) {
  if (/#EXT-X-KEY:(?!.*METHOD=NONE)/i.test(text) || /#EXT-X-SESSION-KEY:/i.test(text)) {
    throw new Error("HLS terenkripsi tidak didukung.");
  }
  if (/#EXT-X-BYTERANGE/i.test(text)) throw new Error("Playlist byte-range belum didukung.");
  if (/#EXT-X-PART:/i.test(text)) throw new Error("Playlist low-latency HLS belum didukung.");
}

export function parseVariants(text, finalUrl) {
  validateM3u8Header(text);
  validateUnsupportedTags(text);
  const lines = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const audioGroups = new Map();
  for (const line of lines) {
    if (!line.startsWith("#EXT-X-MEDIA:")) continue;
    const attributes = parseAttributeList(line.slice(line.indexOf(":") + 1));
    if (attributes.TYPE !== "AUDIO" || !attributes.URI || !attributes["GROUP-ID"]) continue;
    const rendition = {
      url: new URL(attributes.URI, finalUrl).href,
      isDefault: attributes.DEFAULT === "YES",
      autoselect: attributes.AUTOSELECT === "YES"
    };
    const current = audioGroups.get(attributes["GROUP-ID"]);
    if (!current || rendition.isDefault || (!current.isDefault && rendition.autoselect && !current.autoselect)) {
      audioGroups.set(attributes["GROUP-ID"], rendition);
    }
  }
  const variants = [];
  for (let index = 0; index < lines.length; index++) {
    if (!lines[index].startsWith("#EXT-X-STREAM-INF:")) continue;
    const attributes = parseAttributeList(lines[index].slice(lines[index].indexOf(":") + 1));
    const bandwidth = Number(attributes.BANDWIDTH || 0);
    const averageBandwidth = Number(attributes["AVERAGE-BANDWIDTH"] || 0);
    const resolution = String(attributes.RESOLUTION || "").match(/^(\d+)x(\d+)$/i);
    const uri = lines.slice(index + 1).find(line => !line.startsWith("#"));
    if (!uri) throw new Error("URI variant tidak ditemukan.");
    variants.push({
      id: String(index),
      bandwidth: bandwidth || averageBandwidth,
      width: resolution ? Number(resolution[1]) : 0,
      height: resolution ? Number(resolution[2]) : 0,
      pixels: resolution ? Number(resolution[1]) * Number(resolution[2]) : 0,
      url: new URL(uri, finalUrl).href,
      audioUrl: attributes.AUDIO ? audioGroups.get(attributes.AUDIO)?.url || null : null
    });
  }
  return variants.sort((a, b) => b.bandwidth - a.bandwidth || b.pixels - a.pixels);
}

export function qualityLabel(variant) {
  if (variant.height) {
    const rate = variant.bandwidth ? ` · ~${(variant.bandwidth / 1_000_000).toFixed(1)} Mbps` : "";
    return `${variant.height}p${rate}`;
  }
  return variant.bandwidth ? `${(variant.bandwidth / 1_000_000).toFixed(1)} Mbps` : "Source quality";
}

export function parseMediaPlaylist(text, finalUrl, name) {
  validateM3u8Header(text);
  validateUnsupportedTags(text);
  const lines = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const maps = lines.filter(line => line.startsWith("#EXT-X-MAP:"));
  if (maps.length > 1) throw new Error("Playlist yang mengganti init segment di tengah stream belum didukung.");
  const mapAttributes = maps.length ? parseAttributeList(maps[0].slice(maps[0].indexOf(":") + 1)) : null;
  if (mapAttributes?.BYTERANGE) throw new Error("Init segment byte-range belum didukung.");
  if (maps.length && !mapAttributes?.URI) throw new Error("URI init segment tidak ditemukan.");
  const segments = lines.filter(line => !line.startsWith("#")).map(line => new URL(line, finalUrl).href);
  if (!segments.length) throw new Error("Segmen media tidak ditemukan.");
  return {
    name,
    segments,
    initSegmentUrl: mapAttributes?.URI ? new URL(mapAttributes.URI, finalUrl).href : null,
    container: mapAttributes ? "mp4" : "ts",
    hasEndList: lines.includes("#EXT-X-ENDLIST")
  };
}
