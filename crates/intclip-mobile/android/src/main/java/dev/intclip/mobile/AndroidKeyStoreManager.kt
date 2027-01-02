package dev.intclip.mobile

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Stores optional proxy credentials encrypted under an `AndroidKeyStore`
 * AES-256-GCM key (never written in plaintext).
 */
class AndroidKeyStoreManager(private val context: Context) {
    private val keyAlias = "IntClipProxyAuthKey"
    private val prefsName = "intclip_secure_prefs"
    private val credKey = "proxy_auth_blob"

    fun saveCredentials(username: String, password: String) {
        val payload = JSONObject().apply {
            put("u", username)
            put("p", password)
        }.toString().toByteArray(Charsets.UTF_8)

        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateSecretKey())
        val encrypted = cipher.doFinal(payload)
        val iv = cipher.iv

        val blob = JSONObject().apply {
            put("iv", Base64.encodeToString(iv, Base64.NO_WRAP))
            put("ct", Base64.encodeToString(encrypted, Base64.NO_WRAP))
        }.toString()

        context.getSharedPreferences(prefsName, Context.MODE_PRIVATE)
            .edit()
            .putString(credKey, blob)
            .apply()
    }

    fun readCredentials(): Pair<String, String>? {
        val raw = context.getSharedPreferences(prefsName, Context.MODE_PRIVATE)
            .getString(credKey, null) ?: return null
        return try {
            val obj = JSONObject(raw)
            val iv = Base64.decode(obj.getString("iv"), Base64.NO_WRAP)
            val ct = Base64.decode(obj.getString("ct"), Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateSecretKey(), GCMParameterSpec(128, iv))
            val plain = String(cipher.doFinal(ct), Charsets.UTF_8)
            val creds = JSONObject(plain)
            creds.getString("u") to creds.getString("p")
        } catch (_: Exception) {
            null
        }
    }

    fun clearCredentials() {
        context.getSharedPreferences(prefsName, Context.MODE_PRIVATE)
            .edit()
            .remove(credKey)
            .apply()
    }

    private fun getOrCreateSecretKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey(keyAlias, null) as? SecretKey)?.let { return it }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        gen.init(
            KeyGenParameterSpec.Builder(
                keyAlias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return gen.generateKey()
    }
}
