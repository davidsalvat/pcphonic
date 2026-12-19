// Generates admin_proof_vector.txt: a proof signed the way the Android app signs it (JCA
// "SHA256withECDSA" over a secp256r1 key, public key from PublicKey.getEncoded()), with the
// 121-byte message built here independently of the Rust code (spec §6.6, WS1 proof_message).
//
// Run with any JDK 17+ (for example the Android Studio JBR), from this folder:
//   java AdminProofVector.java > admin_proof_vector.txt
// The Rust test admin::tests::jca_vector_verifies checks the output. Test data only: the key is
// thrown away after the run.

import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.spec.ECGenParameterSpec;
import java.util.Arrays;
import java.util.HexFormat;

public class AdminProofVector {
    public static void main(String[] args) throws Exception {
        byte[] domain = "PCphonic admin proof v1\0".getBytes(StandardCharsets.US_ASCII);
        byte[] pc = new byte[32];
        Arrays.fill(pc, (byte) 0xC0);
        byte[] cert = "this phone's certificate (DER in the app)".getBytes(StandardCharsets.US_ASCII);
        byte purpose = 3; // AdminAction
        byte[] nonce = new byte[32];
        Arrays.fill(nonce, (byte) 0x5A);

        ByteArrayOutputStream m = new ByteArrayOutputStream();
        m.write(domain);
        m.write(pc);
        m.write(MessageDigest.getInstance("SHA-256").digest(cert));
        m.write(purpose);
        m.write(nonce);
        byte[] message = m.toByteArray();
        if (message.length != 121) throw new IllegalStateException("message is not 121 bytes");

        KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
        g.initialize(new ECGenParameterSpec("secp256r1"));
        KeyPair pair = g.generateKeyPair();
        Signature s = Signature.getInstance("SHA256withECDSA");
        s.initSign(pair.getPrivate());
        s.update(message);
        byte[] signature = s.sign();

        HexFormat hex = HexFormat.of();
        System.out.println("spki " + hex.formatHex(pair.getPublic().getEncoded()));
        System.out.println("cert " + hex.formatHex(cert));
        System.out.println("pc " + hex.formatHex(pc));
        System.out.println("purpose " + purpose);
        System.out.println("nonce " + hex.formatHex(nonce));
        System.out.println("message " + hex.formatHex(message));
        System.out.println("signature " + hex.formatHex(signature));
    }
}
