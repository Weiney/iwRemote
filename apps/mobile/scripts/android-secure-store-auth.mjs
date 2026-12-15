// BiometricPrompt + session grace-lease helper embedded into IwrSecureStorePlugin.kt.

export const IWR_SECURE_STORE_AUTH_KT = `internal class IwrBiometricGate {
    private val graceLeases = ConcurrentHashMap<String, Long>()

    fun clearAll() {
        graceLeases.clear()
    }

    fun clearScope(scopeId: String?) {
        val sid = scopeId?.trim().orEmpty()
        if (sid.isNotEmpty()) {
            val prefix = "\$sid|"
            val it = graceLeases.keys.iterator()
            while (it.hasNext()) {
                if (it.next().startsWith(prefix)) it.remove()
            }
        } else {
            graceLeases.clear()
        }
    }

    private fun leaseKey(scopeId: String?, targetKey: String?): String? {
        val sid = scopeId?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        val tid = targetKey?.trim()?.takeIf { it.isNotEmpty() } ?: "*"
        return "\$sid|\$tid"
    }

    private fun hasActiveLease(scopeId: String?, targetKey: String?): Boolean {
        val now = System.currentTimeMillis()
        val it = graceLeases.entries.iterator()
        while (it.hasNext()) {
            if (it.next().value <= now) it.remove()
        }
        val exact = leaseKey(scopeId, targetKey)?.let { graceLeases[it] ?: 0L } ?: 0L
        val wildcard = leaseKey(scopeId, "*")?.let { graceLeases[it] ?: 0L } ?: 0L
        return exact > now || wildcard > now
    }

    fun evaluate(
        act: FragmentActivity?,
        reason: String,
        scopeId: String?,
        targetKey: String?,
        onDone: (Boolean, String, String?) -> Unit
    ) {
        if (hasActiveLease(scopeId, targetKey)) {
            onDone(true, "", null)
            return
        }
        if (act == null) {
            onDone(false, "unavailable", "activity_unavailable")
            return
        }
        act.runOnUiThread {
            val authenticators = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Authenticators.BIOMETRIC_STRONG or Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL
            } else {
                Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL
            }
            val canAuth = BiometricManager.from(act).canAuthenticate(authenticators)
            if (canAuth != BiometricManager.BIOMETRIC_SUCCESS) {
                val mapped = if (canAuth == BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED) "not_configured" else "unavailable"
                onDone(false, mapped, null)
                return@runOnUiThread
            }
            val subtitle = reason.trim().ifEmpty { "Verify device owner to access saved credentials" }
            val promptBuilder = BiometricPrompt.PromptInfo.Builder()
                .setTitle("iwRemote")
                .setSubtitle(subtitle)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                promptBuilder.setAllowedAuthenticators(authenticators)
            } else {
                @Suppress("DEPRECATION")
                promptBuilder.setDeviceCredentialAllowed(true)
            }
            BiometricPrompt(
                act,
                ContextCompat.getMainExecutor(act),
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        leaseKey(scopeId, targetKey)?.let { key ->
                            graceLeases[key] = System.currentTimeMillis() + GRACE_LEASE_MS
                        }
                        onDone(true, "", null)
                    }

                    override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                        val code = when (errorCode) {
                            BiometricPrompt.ERROR_USER_CANCELED,
                            BiometricPrompt.ERROR_NEGATIVE_BUTTON,
                            BiometricPrompt.ERROR_CANCELED -> "canceled"
                            BiometricPrompt.ERROR_NO_BIOMETRICS,
                            BiometricPrompt.ERROR_NO_DEVICE_CREDENTIAL -> "not_configured"
                            BiometricPrompt.ERROR_HW_NOT_PRESENT,
                            BiometricPrompt.ERROR_HW_UNAVAILABLE -> "unavailable"
                            else -> "failed"
                        }
                        onDone(false, code, errString.toString())
                    }
                }
            ).authenticate(promptBuilder.build())
        }
    }

    companion object {
        private const val GRACE_LEASE_MS = 45_000L
    }
}`;
