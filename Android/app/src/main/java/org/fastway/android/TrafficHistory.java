package org.fastway.android;

import java.time.LocalTime;
import java.time.format.DateTimeFormatter;
import java.util.Arrays;
import java.util.Locale;

final class TrafficHistory {
    private record Reading(long time, long upload, long download) {}
    private record Sample(long time, float upload, float download) {}
    record Window(float[] upload, float[] download, int[] counts, float peakUpload, float peakDownload) {
        int nearest(int index, int direction) {
            for (int i = index; i >= 0 && i < counts.length; i += direction)
                if (counts[i] > 0) return i;
            return -1;
        }
    }

    private static final DateTimeFormatter CLOCK = DateTimeFormatter.ofPattern("HH:mm:ss", Locale.ROOT);
    private final Sample[] samples = new Sample[420];
    private int next, count;
    private Reading baseline, latest;
    private LocalTime lastTime, pausedAt;
    private long session;

    void clear() {
        session++;
        baseline = latest = null;
        lastTime = pausedAt = null;
        resetSamples();
    }

    private void resetSamples() {
        Arrays.fill(samples, null);
        next = count = 0;
    }

    void sample(long elapsedRealtime, long uploadTotal, long downloadTotal) {
        if (uploadTotal < 0 || downloadTotal < 0) {
            baseline = latest = null;
            resetSamples();
            return;
        }
        Reading previous = latest;
        latest = new Reading(elapsedRealtime, uploadTotal, downloadTotal);
        long elapsed = baseline == null ? 0 : elapsedRealtime - baseline.time;
        if (previous == null || elapsedRealtime < previous.time || elapsed > 2500
                || uploadTotal < previous.upload || downloadTotal < previous.download) {
            resetSamples();
        } else if (elapsed < 800) {
            return;
        } else {
            samples[next] = new Sample(elapsedRealtime,
                    (uploadTotal - baseline.upload) * 1000f / elapsed,
                    (downloadTotal - baseline.download) * 1000f / elapsed);
            next = (next + 1) % samples.length;
            count = Math.min(count + 1, samples.length);
        }
        baseline = latest;
        lastTime = LocalTime.now();
    }

    long session() { return session; }
    boolean available() { return latest != null; }
    boolean hasSamples() { return count != 0; }
    long uploaded() { return available() ? latest.upload : 0; }
    long downloaded() { return available() ? latest.download : 0; }
    String uploadRate() { return hasSamples() ? Ui.rate(atAge(0).upload) : "—"; }
    String downloadRate() { return hasSamples() ? Ui.rate(atAge(0).download) : "—"; }
    boolean paused() { return pausedAt != null; }
    String timeAgo(int seconds) { return CLOCK.format(pausedAt.minusSeconds(seconds)); }

    TrafficHistory freeze() {
        TrafficHistory copy = new TrafficHistory();
        System.arraycopy(samples, 0, copy.samples, 0, samples.length);
        copy.next = next;
        copy.count = count;
        copy.latest = latest;
        copy.pausedAt = lastTime;
        copy.session = session;
        return copy;
    }

    private Sample atAge(int index) {
        return samples[(next + samples.length - 1 - index) % samples.length];
    }

    Window window(int seconds) {
        int step = seconds == 300 ? 5 : 1;
        int bars = seconds / step;
        float[] up = new float[bars], down = new float[bars];
        int[] counts = new int[bars];
        float peakUp = 0, peakDown = 0;
        for (int i = 0; i < count; i++) {
            Sample sample = atAge(i);
            long age = atAge(0).time - sample.time;
            if (age >= seconds * 1000L) break;
            int index = bars - 1 - (int) (age / (step * 1000L));
            counts[index]++;
            up[index] += sample.upload;
            down[index] += sample.download;
            peakUp = Math.max(peakUp, sample.upload);
            peakDown = Math.max(peakDown, sample.download);
        }
        for (int i = 0; i < bars; i++) {
            if (counts[i] == 0) continue;
            up[i] /= counts[i];
            down[i] /= counts[i];
        }
        return new Window(up, down, counts, peakUp, peakDown);
    }
}
