package org.fastway.android;

import android.content.Context;
import android.util.AtomicFile;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

final class CoreFiles {
    private static String path;

    private static File root(Context context) {
        return new File(context.getNoBackupFilesDir(), "core-v1");
    }

    static String forStatus(Context context) throws IOException {
        File root = root(context);
        return Files.notExists(root.toPath()) ? root.getAbsolutePath() : directory(context);
    }

    static synchronized String directory(Context context) throws IOException {
        if (path != null) return path;
        File root = root(context);
        File assets = new File(root, "assets");
        if (!assets.isDirectory() && !assets.mkdirs()) throw new IOException();
        for (String name : new String[]{"geoip.dat", "geosite.dat"}) {
            install(context, name, new AtomicFile(new File(assets, name)));
        }
        path = root.getAbsolutePath();
        return path;
    }

    private static void install(Context context, String name, AtomicFile target) throws IOException {
        byte[] expected;
        try (InputStream hash = context.getAssets().open("rules/" + name + ".sha256")) {
            expected = hash.readAllBytes();
        }
        if (target.getBaseFile().isFile()) {
            try (FileInputStream file = target.openRead()) {
                if (MessageDigest.isEqual(expected, digest(file, null))) return;
            }
        }
        FileOutputStream output = target.startWrite();
        try (InputStream bundled = context.getAssets().open("rules/" + name)) {
            if (!MessageDigest.isEqual(expected, digest(bundled, output))) throw new IOException();
            target.finishWrite(output);
        } catch (IOException failure) {
            target.failWrite(output);
            throw failure;
        }
    }

    private static byte[] digest(InputStream source, FileOutputStream copy) throws IOException {
        try {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            byte[] buffer = new byte[65536];
            int count;
            while ((count = source.read(buffer)) != -1) {
                hash.update(buffer, 0, count);
                if (copy != null) copy.write(buffer, 0, count);
            }
            return hash.digest();
        } catch (NoSuchAlgorithmException e) {
            throw new IOException(e);
        }
    }
}
