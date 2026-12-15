// Native Android Capacitor 7 low-latency AudioTrack PCM16 stereo playback plugin.

export const IWR_AUDIO_PLUGIN_KT = `package com.iwremote.app

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Build
import android.util.Base64
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin
import java.util.concurrent.Executors

@CapacitorPlugin(name = "IwrAudio")
class IwrAudioPlugin : Plugin() {

    private val audioExecutor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "iwr-audio-track").apply {
            priority = Thread.MAX_PRIORITY
            isDaemon = true
        }
    }

    private var audioTrack: AudioTrack? = null
    private var currentSampleRate: Int = 0

    private fun releaseTrackLocked() {
        val existing = audioTrack ?: return
        audioTrack = null
        currentSampleRate = 0
        try {
            if (existing.state == AudioTrack.STATE_INITIALIZED) {
                if (existing.playState == AudioTrack.PLAYSTATE_PLAYING) {
                    existing.pause()
                }
                existing.flush()
                existing.stop()
            }
        } catch (_: IllegalStateException) {
            // Ignore already-stopped track transitions.
        } finally {
            existing.release()
        }
    }

    private fun ensureTrackLocked(sampleRate: Int): AudioTrack? {
        val existing = audioTrack
        if (existing != null &&
            existing.state == AudioTrack.STATE_INITIALIZED &&
            currentSampleRate == sampleRate
        ) {
            return existing
        }
        releaseTrackLocked()

        val minBuf = AudioTrack.getMinBufferSize(
            sampleRate,
            AudioFormat.CHANNEL_OUT_STEREO,
            AudioFormat.ENCODING_PCM_16BIT
        )
        if (minBuf <= 0) {
            return null
        }
        val targetBufferBytes = maxOf(minBuf * 2, (sampleRate / 10) * BYTES_PER_STEREO_FRAME)
        val attrs = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
            .build()
        val format = AudioFormat.Builder()
            .setSampleRate(sampleRate)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .build()
        val builder = AudioTrack.Builder()
            .setAudioAttributes(attrs)
            .setAudioFormat(format)
            .setBufferSizeInBytes(targetBufferBytes)
            .setTransferMode(AudioTrack.MODE_STREAM)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            builder.setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
        }
        return try {
            val track = builder.build()
            if (track.state != AudioTrack.STATE_INITIALIZED) {
                track.release()
                null
            } else {
                audioTrack = track
                currentSampleRate = sampleRate
                track
            }
        } catch (_: UnsupportedOperationException) {
            null
        }
    }

    @PluginMethod
    fun enqueue(call: PluginCall) {
        val pcm16 = call.getString("pcm16")
        val frames = call.getInt("frames") ?: 0
        if (pcm16.isNullOrEmpty() || frames !in 1..MAX_FRAMES_PER_CALL) {
            call.reject("invalid_audio_frame")
            return
        }
        val sampleRateRaw = call.getDouble("sampleRate") ?: 48000.0
        if (!sampleRateRaw.isFinite() || sampleRateRaw < MIN_SAMPLE_RATE || sampleRateRaw > MAX_SAMPLE_RATE) {
            call.reject("invalid_audio_sample_rate")
            return
        }
        val requiredBytes = frames * BYTES_PER_STEREO_FRAME
        val pcmBytes = try {
            Base64.decode(pcm16, Base64.DEFAULT)
        } catch (_: IllegalArgumentException) {
            null
        }
        if (pcmBytes == null || pcmBytes.size < requiredBytes) {
            call.reject("invalid_audio_payload")
            return
        }
        val sampleRate = sampleRateRaw.toInt()

        audioExecutor.execute {
            val track = ensureTrackLocked(sampleRate)
            if (track == null) {
                call.reject("audio_track_unavailable")
                return@execute
            }
            try {
                if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                    track.play()
                }
                val written = track.write(pcmBytes, 0, requiredBytes)
                if (written < 0) {
                    releaseTrackLocked()
                    call.reject("audio_track_write_failed")
                    return@execute
                }
                call.resolve(JSObject().put("ok", true))
            } catch (ex: IllegalStateException) {
                releaseTrackLocked()
                call.reject("audio_track_start_failed", ex)
            }
        }
    }

    @PluginMethod
    fun stop(call: PluginCall) {
        audioExecutor.execute {
            releaseTrackLocked()
            call.resolve()
        }
    }

    override fun handleOnDestroy() {
        audioExecutor.execute {
            releaseTrackLocked()
        }
        audioExecutor.shutdown()
        super.handleOnDestroy()
    }

    companion object {
        private const val BYTES_PER_STEREO_FRAME = 4
        private const val MAX_FRAMES_PER_CALL = 8192
        private const val MIN_SAMPLE_RATE = 8000.0
        private const val MAX_SAMPLE_RATE = 192000.0
    }
}
`;
