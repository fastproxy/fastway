package org.fastway.android;

final class Native {
    static { System.loadLibrary("fastway_android"); }

    interface Progress { boolean onStage(int attempt); }
    static final int EXPIRED = 2;

    static native byte[] request(String directory);
    static native byte[] subscriptionAddress(String directory, String name);
    static native boolean validate(String directory, String ip, int[] ports, byte[] client, byte[] ca);
    static native int lastConnect();
    static native boolean traffic(long generation, long[] totals);
    static native String command(String directory, long generation, String request, byte[] data);
    static native int runCore(String directory, long generation, int tunFd, int cancelFd, Progress progress);
    static native int runPrivate(String directory, String identity, long generation, String ip,
                                 int[] ports, byte[] client, byte[] ca, int tunFd, int cancelFd, Progress progress);
}
