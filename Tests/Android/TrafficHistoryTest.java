package org.fastway.android;

import java.util.Arrays;

public final class TrafficHistoryTest {
    public static void main(String[] args) {
        var history = new TrafficHistory();
        history.sample(0, 10, 20);
        history.sample(1000, 1010, 2020);
        require(history.uploadRate() == 1000 && history.downloadRate() == 2000, "first interval");
        var frozen = history.freeze();

        long up = 1L << 33;
        long down = 1L << 34;
        history.sample(3501, up, down);
        require(!history.hasSamples() && history.downloadRate() < 0, "gap clears rates");
        require(history.available() && history.uploaded() == up && history.downloaded() == down,
                "gap preserves cumulative bytes");
        require(Arrays.stream(history.window(60).counts()).sum() == 0, "old bars cleared");
        history.sample(3701, up + 1, down + 2);
        require(!history.hasSamples() && history.downloaded() == down + 2, "short interval updates totals");
        history.sample(4501, up + 40, down + 50);
        require(history.uploadRate() == 40 && history.downloadRate() == 50, "new baseline");
        history.sample(7001, up + 90, down + 125);
        require(history.uploadRate() == 20 && history.downloadRate() == 30, "exactly 2.5 seconds");
        require(frozen.paused() && frozen.downloaded() == 2020 && frozen.downloadRate() == 2000,
                "paused view owns its samples");

        history.sample(8001, 0, 0);
        require(!history.hasSamples() && history.available(), "reset counters");
        for (int i = 1; i <= 1000; i++) history.sample(8001 + i * 1000L, i * 11L, i * 17L);
        var window = history.window(300);
        require(window.counts().length == 60 && Arrays.stream(window.counts()).allMatch(n -> n == 5),
                "five-minute window after wrapping");
        require(window.peakDownload() == 17 && window.peakUpload() == 11, "peak rates");
        history.sample(0, 11000, 17000);
        require(!history.hasSamples() && history.uploaded() == 11000, "clock jumps back");
        history.sample(1000, -1, 17001);
        require(!history.available() && !history.hasSamples(), "invalid counters");
        history.clear();
        require(history.session() != frozen.session() && !history.available(), "session boundary");
    }

    private static void require(boolean condition, String check) {
        if (!condition) throw new AssertionError(check);
    }
}
