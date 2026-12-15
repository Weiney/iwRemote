// Android Keystore AES/GCM/NoPadding storage helper embedded into IwrSecureStorePlugin.kt.

export const IWR_SECURE_STORE_VAULT_KT = `internal object IwrKeystoreVault {
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val KEY_ALIAS = "com.iwremote.securestore.aes256.v1"
    private const val PREFS_NAME = "com.iwremote.secure_store"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val GCM_TAG_BITS = 128
    private val UNLOCK_FP_REGEX = Regex("^[0-9a-f]{16,64}$")

    fun normalizeFingerprint(raw: String?): String? {
        val clean = raw?.trim()?.lowercase() ?: return null
        return if (UNLOCK_FP_REGEX.matches(clean)) clean else null
    }

    fun normalizeConnKey(raw: String?): String? {
        val clean = raw?.trim() ?: return null
        return if (clean.isNotEmpty() && clean.length <= 256) clean else null
    }

    private fun prefs(ctx: Context): SharedPreferences =
        ctx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    @Synchronized
    private fun getOrCreateSecretKey(): SecretKey {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        val existing = (ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.secretKey
        if (existing != null) return existing

        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val spec = KeyGenParameterSpec.Builder(
            KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        generator.init(spec)
        return generator.generateKey()
    }

    fun hasEntry(ctx: Context, namespace: String, key: String): Boolean =
        prefs(ctx).contains("\$namespace:\$key")

    fun deleteEntry(ctx: Context, namespace: String, key: String) {
        prefs(ctx).edit().remove("\$namespace:\$key").apply()
    }

    fun writeString(ctx: Context, namespace: String, key: String, plaintext: String) {
        val storageKey = "\$namespace:\$key"
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateSecretKey())
        cipher.updateAAD(storageKey.toByteArray(Charsets.UTF_8))
        val iv = cipher.iv
        val encrypted = cipher.doFinal(plaintext.toByteArray(Charsets.UTF_8))
        val packed = ByteArray(1 + iv.size + encrypted.size)
        packed[0] = iv.size.toByte()
        System.arraycopy(iv, 0, packed, 1, iv.size)
        System.arraycopy(encrypted, 0, packed, 1 + iv.size, encrypted.size)
        val encoded = Base64.encodeToString(packed, Base64.NO_WRAP)
        prefs(ctx).edit().putString(storageKey, encoded).apply()
    }

    fun readString(ctx: Context, namespace: String, key: String): String? {
        val storageKey = "\$namespace:\$key"
        val encoded = prefs(ctx).getString(storageKey, null) ?: return null
        val packed = Base64.decode(encoded, Base64.DEFAULT)
        if (packed.size < 14) throw IllegalStateException("corrupt_keystore_blob")
        val ivLen = packed[0].toInt() and 0xFF
        if (ivLen !in 12..16 || packed.size <= 1 + ivLen) {
            throw IllegalStateException("invalid_keystore_iv")
        }
        val iv = packed.copyOfRange(1, 1 + ivLen)
        val cipherBytes = packed.copyOfRange(1 + ivLen, packed.size)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateSecretKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
        cipher.updateAAD(storageKey.toByteArray(Charsets.UTF_8))
        return String(cipher.doFinal(cipherBytes), Charsets.UTF_8)
    }

    fun decodeUnlockPayload(rawJson: String?): Pair<String, Boolean>? {
        if (rawJson.isNullOrEmpty()) return null
        return try {
            val obj = JSONObject(rawJson)
            if (!obj.has("password")) return null
            val password = obj.optString("password", "")
            val autoUnlock = obj.optBoolean("autoUnlock", false)
            password to autoUnlock
        } catch (_: Exception) {
            null
        }
    }

    fun encodeUnlockPayload(password: String, autoUnlock: Boolean): String =
        JSONObject().put("password", password).put("autoUnlock", autoUnlock).toString()
}`;
