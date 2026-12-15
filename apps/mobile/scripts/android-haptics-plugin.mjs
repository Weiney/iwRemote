// Native Android Capacitor 7 haptic feedback plugin using VibrationEffect & HapticFeedbackConstants.

export const IWR_HAPTICS_PLUGIN_KT = `package com.iwremote.app

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.view.HapticFeedbackConstants
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin

@CapacitorPlugin(name = "IwrHaptics")
class IwrHapticsPlugin : Plugin() {

    @Volatile
    private var lastSelectionAtMs: Long = 0L

    private fun resolveVibrator(): Vibrator? {
        val ctx = context ?: return null
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val mgr = ctx.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager
            mgr?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            ctx.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }
    }

    @PluginMethod
    fun trigger(call: PluginCall) {
        val kind = call.getString("kind") ?: "selection"
        if (kind == "selection") {
            val now = SystemClock.elapsedRealtime()
            if (now - lastSelectionAtMs < SELECTION_MIN_INTERVAL_MS) {
                call.resolve()
                return
            }
            lastSelectionAtMs = now
        }

        val vibrator = resolveVibrator()
        if (vibrator != null && vibrator.hasVibrator()) {
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    val effectId = when (kind) {
                        "medium" -> VibrationEffect.EFFECT_CLICK
                        "rigid" -> VibrationEffect.EFFECT_HEAVY_CLICK
                        "light" -> VibrationEffect.EFFECT_TICK
                        else -> VibrationEffect.EFFECT_TICK
                    }
                    vibrator.vibrate(VibrationEffect.createPredefined(effectId))
                } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    val (durationMs, amplitude) = when (kind) {
                        "medium" -> 18L to 180
                        "rigid" -> 14L to 230
                        "light" -> 10L to 110
                        else -> 6L to 65
                    }
                    vibrator.vibrate(VibrationEffect.createOneShot(durationMs, amplitude))
                } else {
                    val durationMs = when (kind) {
                        "medium" -> 18L
                        "rigid" -> 14L
                        "light" -> 10L
                        else -> 6L
                    }
                    @Suppress("DEPRECATION")
                    vibrator.vibrate(durationMs)
                }
                call.resolve()
                return
            } catch (_: SecurityException) {
                // Fall back to view haptic feedback below if VIBRATE permission is restricted.
            }
        }

        val act = activity
        act?.runOnUiThread {
            val feedbackConstant = when (kind) {
                "medium" -> HapticFeedbackConstants.VIRTUAL_KEY
                "rigid" -> HapticFeedbackConstants.LONG_PRESS
                "light" -> HapticFeedbackConstants.KEYBOARD_TAP
                else -> HapticFeedbackConstants.CLOCK_TICK
            }
            act.window?.decorView?.performHapticFeedback(feedbackConstant)
        }
        call.resolve()
    }

    companion object {
        private const val SELECTION_MIN_INTERVAL_MS = 42L
    }
}
`;
