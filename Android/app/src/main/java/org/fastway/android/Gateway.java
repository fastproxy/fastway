package org.fastway.android;

import android.content.Context;
import android.util.AtomicFile;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;

final class Gateway {
    final String ip;
    final int port;
    final int multi, quic, hy2;
    final byte[] client;
    final byte[] ca;

    Gateway(String ip, int port, int multi, int quic, int hy2, byte[] client, byte[] ca) {
        this.ip = ip;
        this.port = port;
        this.multi = multi;
        this.quic = quic;
        this.hy2 = hy2;
        this.client = client;
        this.ca = ca;
    }

    String endpoints() {
        String[] hosts = ip.split(",");
        for (int i = 0; i < hosts.length; i++) {
            String host = hosts[i];
            hosts[i] = (host.contains(":") ? "[" + host + "]" : host) + ":" + port;
        }
        return String.join("\n", hosts);
    }

    int[] ports() { return new int[]{port, multi, quic, hy2}; }
    int multiPort() { return multi == 0 ? 8443 : multi; }
    int quicPort() { return quic == 0 ? multiPort() : quic; }
    int hy2Port() { return hy2 == 0 ? port : hy2; }

    static String directory(Context context) {
        return context.getNoBackupFilesDir().getAbsolutePath();
    }

    private static AtomicFile profile(Context context) {
        return new AtomicFile(new File(directory(context), "gateway-v1"));
    }

    static synchronized byte[] request(Context context) throws IOException {
        byte[] result = Native.request(directory(context));
        if (result == null || result.length == 0) throw new IOException();
        return result;
    }

    private static int checkSize(int size) throws IOException {
        if (size < 1 || size > 65536) throw new IOException();
        return size;
    }

    private static byte[] readCertificate(DataInputStream input) throws IOException {
        byte[] pem = new byte[checkSize(input.readInt())];
        input.readFully(pem);
        return pem;
    }

    static synchronized Gateway load(Context context) {
        try (DataInputStream input = new DataInputStream(profile(context).openRead())) {
            String ip = input.readUTF();
            int port = input.readUnsignedShort();
            byte[] client = readCertificate(input), ca = readCertificate(input);
            int extension = input.read();
            if (extension == -1) return new Gateway(ip, port, 0, 0, 0, client, ca);
            if (extension != 1) return null;
            Gateway gateway = new Gateway(ip, port, input.readUnsignedShort(), input.readUnsignedShort(),
                    input.readUnsignedShort(), client, ca);
            return input.read() == -1 ? gateway : null;
        } catch (IOException e) {
            return null;
        }
    }

    void save(Context context) throws IOException {
        synchronized (Gateway.class) {
            if (client == null || ca == null || ip == null) throw new IOException();
            checkSize(client.length);
            checkSize(ca.length);
            if (!Native.validate(directory(context), ip, ports(), client, ca)) throw new IOException();

            AtomicFile file = profile(context);
            FileOutputStream stream = file.startWrite();
            try {
                DataOutputStream output = new DataOutputStream(stream);
                output.writeUTF(ip);
                output.writeShort(port);
                output.writeInt(client.length);
                output.write(client);
                output.writeInt(ca.length);
                output.write(ca);
                output.writeByte(1);
                output.writeShort(multi);
                output.writeShort(quic);
                output.writeShort(hy2);
                output.flush();
                file.finishWrite(stream);
            } catch (IOException e) {
                file.failWrite(stream);
                throw e;
            }
        }
    }
}
