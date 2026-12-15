package ru.miro.probe;

import android.content.Context;
import android.security.keystore.*;
import android.util.Base64;
import java.security.*;
import javax.crypto.Cipher;
import java.nio.charset.StandardCharsets;

final class Vault {
    private static final String ALIAS="miro.mspos.pair.v1";
    private static KeyStore keys()throws Exception{
        KeyStore keys=KeyStore.getInstance("AndroidKeyStore");keys.load(null);return keys;
    }
    static synchronized PublicKey publicKey()throws Exception{
        KeyStore ks=keys();
        if(!ks.containsAlias(ALIAS)){
            KeyPairGenerator gen=KeyPairGenerator.getInstance("RSA","AndroidKeyStore");
            gen.initialize(new KeyGenParameterSpec.Builder(ALIAS,KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(2048).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_RSA_OAEP)
                .setDigests(KeyProperties.DIGEST_SHA256,KeyProperties.DIGEST_SHA1).build());
            return gen.generateKeyPair().getPublic();
        }
        return ks.getCertificate(ALIAS).getPublicKey();
    }
    static String decrypt(String value)throws Exception{
        Cipher c=Cipher.getInstance("RSA/ECB/OAEPWithSHA-256AndMGF1Padding");
        c.init(Cipher.DECRYPT_MODE,keys().getKey(ALIAS,null));
        return new String(c.doFinal(Base64.decode(value,Base64.NO_WRAP)),StandardCharsets.UTF_8);
    }
    static String seal(String name,String inn)throws Exception{
        Cipher c=Cipher.getInstance("RSA/ECB/OAEPWithSHA-256AndMGF1Padding");
        c.init(Cipher.ENCRYPT_MODE,KeyFactory.getInstance("RSA").generatePublic(
                new java.security.spec.X509EncodedKeySpec(publicKey().getEncoded())),new javax.crypto.spec.OAEPParameterSpec("SHA-256","MGF1",
                java.security.spec.MGF1ParameterSpec.SHA1,javax.crypto.spec.PSource.PSpecified.DEFAULT));
        return Base64.encodeToString(c.doFinal((name+"|"+inn).getBytes(StandardCharsets.UTF_8)),Base64.NO_WRAP);
    }
}
