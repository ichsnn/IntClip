package dev.intclip.mobile

import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaMuxer
import java.nio.ByteBuffer

/**
 * Zero-subprocess Android native muxer (`MediaExtractor` + `MediaMuxer`) for
 * Phase 1 MP4/M4A muxing without bundling external CLI binaries.
 */
object AndroidMediaMuxer {
    fun remuxMp4(videoPath: String, audioPath: String?, outPath: String) {
        val muxer = MediaMuxer(outPath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        val vExtractor = MediaExtractor().apply { setDataSource(videoPath) }
        val aExtractor = audioPath?.let { p -> MediaExtractor().apply { setDataSource(p) } }
        try {
            val vTrackIn = findFirstTrack(vExtractor, "video/")
            val vTrackOut = if (vTrackIn >= 0) {
                vExtractor.selectTrack(vTrackIn)
                muxer.addTrack(vExtractor.getTrackFormat(vTrackIn))
            } else -1

            val aTrackIn = if (aExtractor != null) {
                findFirstTrack(aExtractor, "audio/")
            } else {
                findFirstTrack(vExtractor, "audio/")
            }
            val aTrackOut = if (aTrackIn >= 0) {
                val src = aExtractor ?: vExtractor
                src.selectTrack(aTrackIn)
                muxer.addTrack(src.getTrackFormat(aTrackIn))
            } else -1

            muxer.start()
            val buf = ByteBuffer.allocate(1024 * 1024)
            val info = MediaCodec.BufferInfo()

            if (vTrackOut >= 0) {
                copySamples(vExtractor, muxer, vTrackOut, buf, info)
            }
            if (aTrackOut >= 0) {
                val src = aExtractor ?: vExtractor
                copySamples(src, muxer, aTrackOut, buf, info)
            }
            muxer.stop()
        } finally {
            vExtractor.release()
            aExtractor?.release()
            muxer.release()
        }
    }

    private fun findFirstTrack(extractor: MediaExtractor, mimePrefix: String): Int {
        for (i in 0 until extractor.trackCount) {
            val mime = extractor.getTrackFormat(i).getString("mime") ?: continue
            if (mime.startsWith(mimePrefix)) return i
        }
        return -1
    }

    private fun copySamples(
        extractor: MediaExtractor,
        muxer: MediaMuxer,
        outTrack: Int,
        buf: ByteBuffer,
        info: MediaCodec.BufferInfo
    ) {
        while (true) {
            info.offset = 0
            info.size = extractor.readSampleData(buf, 0)
            if (info.size < 0) break
            info.presentationTimeUs = extractor.sampleTime
            info.flags = extractor.sampleFlags
            muxer.writeSampleData(outTrack, buf, info)
            extractor.advance()
        }
    }
}
