// Native Android Capacitor 7 Keystore AES/GCM + BiometricPrompt credential store plugin.
import { IWR_SECURE_STORE_AUTH_KT } from "./android-secure-store-auth.mjs";
import { IWR_SECURE_STORE_VAULT_KT } from "./android-secure-store-vault.mjs";

export const IWR_SECURE_STORE_PLUGIN_KT = `package com.iwremote.app

import android.content.Context
import android.content.SharedPreferences
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin
import org.json.JSONObject
import java.security.KeyStore
import java.util.concurrent.ConcurrentHashMap
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

${IWR_SECURE_STORE_VAULT_KT}

${IWR_SECURE_STORE_AUTH_KT}

@CapacitorPlugin(name = "IwrSecureStore")
class IwrSecureStorePlugin : Plugin() {

    private val authGate = IwrBiometricGate()

    override fun handleOnPause() {
        authGate.clearAll()
        super.handleOnPause()
    }

    private fun authErrorJson(code: String, message: String? = null): JSObject =
        JSObject().put("ok", false).put("error", code).apply {
            if (!message.isNullOrBlank()) put("message", message)
        }

    private fun readUnlock(ctx: Context?, fp: String?): Pair<String, Boolean>? {
        if (ctx == null || fp == null) return null
        return try {
            IwrKeystoreVault.decodeUnlockPayload(IwrKeystoreVault.readString(ctx, NS_UNLOCK, fp))
        } catch (_: Exception) { null }
    }

    private fun resolveRead(call: PluginCall, namespace: String, key: String?) {
        val ctx = context
        if (ctx == null || key == null) {
            call.resolve(JSObject().put("value", JSONObject.NULL))
            return
        }
        try {
            call.resolve(JSObject().put("value", IwrKeystoreVault.readString(ctx, namespace, key) ?: JSONObject.NULL))
        } catch (ex: Exception) {
            call.reject("keystore_read_failed", ex)
        }
    }

    private fun resolveDelete(call: PluginCall, namespace: String, key: String?, invalidCode: String) {
        val ctx = context ?: run { call.reject("context_unavailable"); return }
        if (key == null) { call.reject(invalidCode); return }
        IwrKeystoreVault.deleteEntry(ctx, namespace, key)
        call.resolve()
    }

    @PluginMethod
    fun get(call: PluginCall) =
        resolveRead(call, NS_UNLOCK, IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint")))

    @PluginMethod
    fun set(call: PluginCall) {
        val ctx = context ?: run { call.reject("context_unavailable"); return }
        val fp = IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint")) ?: run {
            call.reject("invalid_fingerprint"); return
        }
        val value = call.getString("value") ?: run { call.reject("invalid_value"); return }
        try {
            IwrKeystoreVault.writeString(ctx, NS_UNLOCK, fp, value)
            call.resolve()
        } catch (ex: Exception) {
            call.reject("keystore_write_failed", ex)
        }
    }

    @PluginMethod
    fun delete(call: PluginCall) =
        resolveDelete(call, NS_UNLOCK, IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint")), "invalid_fingerprint")

    @PluginMethod
    fun getMeta(call: PluginCall) {
        val decoded = readUnlock(context, IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint")))
        call.resolve(JSObject().put("hasSaved", decoded != null).put("autoUnlock", decoded?.second ?: false))
    }

    @PluginMethod
    fun readAuthenticated(call: PluginCall) {
        val fp = IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint"))
        val decoded = readUnlock(context, fp)
        if (fp == null || decoded == null) {
            call.resolve(JSObject().put("ok", false).put("error", "not_found"))
            return
        }
        authGate.evaluate(activity as? FragmentActivity, call.getString("reason").orEmpty(), call.getString("sessionScopeId"), call.getString("targetKey") ?: fp) { ok, code, msg ->
            if (ok) call.resolve(JSObject().put("ok", true).put("password", decoded.first).put("autoUnlock", decoded.second))
            else call.resolve(authErrorJson(code, msg))
        }
    }

    @PluginMethod
    fun updateAutoUnlock(call: PluginCall) {
        val ctx = context
        val fp = IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint"))
        if (ctx == null || fp == null) { call.resolve(authErrorJson("failed", "invalid_fingerprint")); return }
        val autoUnlock = call.getBoolean("autoUnlock") ?: false
        val decoded = readUnlock(ctx, fp) ?: run { call.resolve(authErrorJson("failed", "not_found")); return }
        val persist = {
            try {
                IwrKeystoreVault.writeString(ctx, NS_UNLOCK, fp, IwrKeystoreVault.encodeUnlockPayload(decoded.first, autoUnlock))
                call.resolve(JSObject().put("ok", true))
            } catch (ex: Exception) {
                call.resolve(authErrorJson("failed", ex.message ?: "keystore_write_failed"))
            }
        }
        if (!autoUnlock) { persist(); return }
        authGate.evaluate(activity as? FragmentActivity, call.getString("reason").orEmpty(), call.getString("sessionScopeId"), call.getString("targetKey") ?: fp) { ok, code, msg ->
            if (ok) persist() else call.resolve(authErrorJson(code, msg))
        }
    }

    @PluginMethod
    fun removeAuthenticated(call: PluginCall) {
        val ctx = context
        val fp = IwrKeystoreVault.normalizeFingerprint(call.getString("fingerprint"))
        if (ctx == null || fp == null || !IwrKeystoreVault.hasEntry(ctx, NS_UNLOCK, fp)) {
            call.resolve(JSObject().put("ok", true))
            return
        }
        authGate.evaluate(activity as? FragmentActivity, call.getString("reason").orEmpty(), call.getString("sessionScopeId"), call.getString("targetKey") ?: fp) { ok, code, msg ->
            if (ok || code == "not_configured" || code == "unavailable") {
                IwrKeystoreVault.deleteEntry(ctx, NS_UNLOCK, fp)
                call.resolve(JSObject().put("ok", true))
            } else {
                call.resolve(authErrorJson(code, msg))
            }
        }
    }

    @PluginMethod
    fun authenticate(call: PluginCall) {
        authGate.evaluate(activity as? FragmentActivity, call.getString("reason").orEmpty(), call.getString("sessionScopeId"), call.getString("targetKey")) { ok, code, msg ->
            if (ok) call.resolve(JSObject().put("ok", true)) else call.resolve(authErrorJson(code, msg))
        }
    }

    @PluginMethod
    fun clearAuthSession(call: PluginCall) {
        authGate.clearScope(call.getString("sessionScopeId"))
        call.resolve(JSObject().put("ok", true))
    }

    @PluginMethod
    fun getConnPassword(call: PluginCall) =
        resolveRead(call, NS_CONN, IwrKeystoreVault.normalizeConnKey(call.getString("key")))

    @PluginMethod
    fun hasConnPassword(call: PluginCall) {
        val ctx = context
        val key = IwrKeystoreVault.normalizeConnKey(call.getString("key"))
        call.resolve(JSObject().put("hasSaved", ctx != null && key != null && IwrKeystoreVault.hasEntry(ctx, NS_CONN, key)))
    }

    @PluginMethod
    fun setConnPassword(call: PluginCall) {
        val ctx = context ?: run { call.reject("context_unavailable"); return }
        val key = IwrKeystoreVault.normalizeConnKey(call.getString("key")) ?: run { call.reject("invalid_key"); return }
        val value = call.getString("value")
        if (value == null) {
            IwrKeystoreVault.deleteEntry(ctx, NS_CONN, key)
            call.resolve()
            return
        }
        try {
            IwrKeystoreVault.writeString(ctx, NS_CONN, key, value)
            call.resolve()
        } catch (ex: Exception) {
            call.reject("keystore_write_failed", ex)
        }
    }

    @PluginMethod
    fun deleteConnPassword(call: PluginCall) =
        resolveDelete(call, NS_CONN, IwrKeystoreVault.normalizeConnKey(call.getString("key")), "invalid_key")

    companion object {
        private const val NS_UNLOCK = "unlock"
        private const val NS_CONN = "conn"
    }
}
`;
