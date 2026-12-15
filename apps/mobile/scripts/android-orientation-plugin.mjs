// Native Android Capacitor 7 orientation, immersive system bars, wake-lock, and external peripheral plugin.

export const IWR_ORIENTATION_PLUGIN_KT = `package com.iwremote.app

import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.hardware.input.InputManager
import android.os.Handler
import android.os.Looper
import android.view.InputDevice
import android.view.WindowManager
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin

@CapacitorPlugin(name = "IwrOrientation")
class IwrOrientationPlugin : Plugin() {

    private var inputManager: InputManager? = null
    private var inputListener: InputManager.InputDeviceListener? = null
    private var mainHandler: Handler? = null
    private var lastEmittedHasKb: Boolean? = null
    private var lastEmittedHasPtr: Boolean? = null

    override fun load() {
        super.load()
        val handler = Handler(Looper.getMainLooper())
        mainHandler = handler
        val manager = context?.getSystemService(Context.INPUT_SERVICE) as? InputManager
        inputManager = manager
        if (manager != null) {
            val listener = object : InputManager.InputDeviceListener {
                override fun onInputDeviceAdded(deviceId: Int) = emitPeripheralState(false)
                override fun onInputDeviceRemoved(deviceId: Int) = emitPeripheralState(false)
                override fun onInputDeviceChanged(deviceId: Int) = emitPeripheralState(false)
            }
            inputListener = listener
            manager.registerInputDeviceListener(listener, handler)
        }
        emitPeripheralState(true)
    }

    override fun handleOnDestroy() {
        inputListener?.let { inputManager?.unregisterInputDeviceListener(it) }
        inputListener = null
        inputManager = null
        mainHandler = null
        super.handleOnDestroy()
    }

    private fun queryPeripheralState(): Pair<Boolean, Boolean> {
        val cfg = context?.resources?.configuration
        val cfgKeyboard = cfg != null &&
            (cfg.keyboard == Configuration.KEYBOARD_QWERTY || cfg.keyboard == Configuration.KEYBOARD_12KEY) &&
            cfg.hardKeyboardHidden != Configuration.HARDKEYBOARDHIDDEN_YES
        val manager = inputManager ?: (context?.getSystemService(Context.INPUT_SERVICE) as? InputManager)
        var hasKb = cfgKeyboard
        var hasPtr = false
        val ids = manager?.inputDeviceIds ?: IntArray(0)
        for (id in ids) {
            val dev = manager?.getInputDevice(id)
            if (dev == null || dev.isVirtual) continue
            val sources = dev.sources
            hasKb = hasKb || (
                dev.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC &&
                    (sources and InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD
                )
            hasPtr = hasPtr || (
                (sources and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE ||
                    (sources and InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD
                )
        }
        return hasKb to hasPtr
    }

    private fun emitPeripheralState(force: Boolean) {
        val (hasKb, hasPtr) = queryPeripheralState()
        if (!force && lastEmittedHasKb == hasKb && lastEmittedHasPtr == hasPtr) return
        lastEmittedHasKb = hasKb
        lastEmittedHasPtr = hasPtr
        val any = hasKb || hasPtr
        val js = "window.__IWR_PERIPHERAL_STATE__={hasExternalKeyboard:$hasKb,hasExternalPointer:$hasPtr,hasExternalPeripheral:$any};window.dispatchEvent(new CustomEvent('iwr:peripheral-change',{detail:window.__IWR_PERIPHERAL_STATE__}));"
        bridge?.webView?.post { bridge?.webView?.evaluateJavascript(js, null) }
    }

    @PluginMethod
    fun getPeripheralState(call: PluginCall) {
        val (hasKb, hasPtr) = queryPeripheralState()
        call.resolve(
            JSObject()
                .put("hasExternalKeyboard", hasKb)
                .put("hasExternalPointer", hasPtr)
                .put("hasExternalPeripheral", hasKb || hasPtr)
        )
    }

    @PluginMethod
    fun setOrientation(call: PluginCall) {
        val mode = call.getString("mode") ?: "portrait"
        val act = activity
        if (act == null) {
            call.resolve(JSObject().put("mode", mode))
            return
        }
        act.runOnUiThread {
            act.requestedOrientation = when (mode) {
                "landscape" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                "auto" -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
                else -> ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            }
            call.resolve(JSObject().put("mode", mode))
        }
    }

    @PluginMethod
    fun setFullscreen(call: PluginCall) {
        val fullscreen = call.getBoolean("fullscreen") ?: false
        val act = activity
        if (act == null) {
            call.resolve(JSObject().put("fullscreen", fullscreen))
            return
        }
        act.runOnUiThread {
            val window = act.window
            val controller = WindowCompat.getInsetsController(window, window.decorView)
            if (fullscreen) {
                controller.systemBarsBehavior =
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(WindowInsetsCompat.Type.systemBars())
            } else {
                controller.show(WindowInsetsCompat.Type.systemBars())
            }
            call.resolve(JSObject().put("fullscreen", fullscreen))
        }
    }

    @PluginMethod
    fun setKeepAwake(call: PluginCall) {
        val enabled = call.getBoolean("enabled") ?: false
        val act = activity
        if (act == null) {
            call.resolve(JSObject().put("enabled", enabled))
            return
        }
        act.runOnUiThread {
            if (enabled) {
                act.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } else {
                act.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
            call.resolve(JSObject().put("enabled", enabled))
        }
    }
}
`;
