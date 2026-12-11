import dev.thinkthen.*;
import java.lang.management.ManagementFactory;
import java.net.URI;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.stream.Stream;

/**
 * The layer waits on the library's call without a thread pool of its own. Run with one
 * virtual-thread carrier: -Djdk.virtualThreadScheduler.parallelism=1.
 */
public final class JavaStreamThreadCases {
    private JavaStreamThreadCases() {}
    private static void check(boolean value, String claim) { if (!value) throw new AssertionError(claim); }
    private static int threads() { return ManagementFactory.getThreadMXBean().getThreadCount(); }
    private static ThinkThen held(BackendFixture fixture) {
        return ThinkThen.builder().backend(Backend.SYSTEMONE).url(URI.create(fixture.base())).apiKey("loopback-only")
            .retry(RetryPolicy.builder().maxRetries(0).attemptTimeout(Duration.ofSeconds(60)).build()).build();
    }

    // Feature: 100 open streams, each having read a row, add no Java threads of the layer's own.
    static void openStreams() {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            client.decide("Ready?", "alpha");
            int before = threads();
            var open = new ArrayList<Stream<Row<Boolean,String>>>();
            try {
                for (int i = 0; i < 100; i++) {
                    var rows = client.decideStream("Ready?", List.of("alpha", "beta"));
                    open.add(rows);
                    check(rows.iterator().hasNext(), "open stream gave no row");
                }
                int added = threads() - before;
                // A layer with a thread per stream adds 100; the JVM may start a compiler thread or two.
                check(added < 10, "100 open streams added " + added + " Java threads");
                System.out.println("100 open streams added " + added + " Java threads");
            } finally { open.forEach(Stream::close); }
        }
    }

    // Feature: a virtual thread waiting on a call leaves its carrier to other virtual threads.
    static void virtualThreads() throws Exception {
        try (var fixture = new BackendFixture("headers"); var client = held(fixture)) {
            for (boolean stream : new boolean[] {false, true}) {
                var outcome = new CompletableFuture<Object>();
                var waiting = Thread.ofVirtual().start(() -> {
                    try {
                        if (stream) try (var rows = client.decideStream("Ready?", List.of("alpha"))) { outcome.complete(rows.toList()); }
                        else outcome.complete(client.decide("Ready?", "alpha"));
                    } catch (Throwable error) { outcome.completeExceptionally(error); }
                });
                check(fixture.command("arrived").equals("arrived"), "virtual-thread call did not reach the backend");
                var progress = new CountDownLatch(1);
                Thread.ofVirtual().start(progress::countDown);
                check(progress.await(5, TimeUnit.SECONDS), "a virtual thread waiting on " + (stream ? "a stream" : "a call") + " stopped the others");
                // On a virtual thread an interrupt cancels the wait, for a stream as for one record.
                waiting.interrupt();
                try { outcome.get(10, TimeUnit.SECONDS); throw new AssertionError("held call returned"); }
                catch (java.util.concurrent.ExecutionException | java.util.concurrent.CancellationException expected) { }
                check(fixture.command("closed").equals("closed"), "the held request was not closed");
            }
        }
    }

    // Feature: rows per second over 20,000 stub records the caller holds.
    static void rowsPerSecond() {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            var records = java.util.Collections.nCopies(20_000, "alpha");
            double best = 0;
            for (int round = 0; round < 3; round++) {
                long start = System.nanoTime();
                try (var rows = client.decideStream("Ready?", records)) { check(rows.count() == 20_000, "lost stub rows"); }
                best = Math.max(best, 20_000 / ((System.nanoTime() - start) / 1e9));
            }
            System.out.println("Java rows per second (stub, best of 3, 20,000 rows): " + Math.round(best));
        }
    }

    // Feature: closing a call whose audit still runs leaves the only carrier to other virtual threads.
    static void closingBusyAudit() throws Exception {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            var source = client.decide("Ready?", "ready").source().orElseThrow();
            int count = 100_000;
            var json = new StringBuilder("{\"operation\":\"audit\",\"manifest\":{\"version\":1,\"question\":{\"function\":\"decide\",\"question\":\"Ready?\"},\"name\":null,")
                .append("\"question_identity\":\"").append(source.questionIdentity()).append("\",\"function\":\"decide\",\"backend\":\"stub\",\"model\":\"")
                .append(source.model()).append("\",\"input_representation\":\"text/v1\",\"offset_unit\":\"utf16\",\"expected_cases\":[");
            for (int c = 1; c <= count; c++) json.append(c == 1 ? "" : ",").append(c);
            json.append("]},\"rows\":[");
            for (int c = 1; c <= count; c++) json.append(c == 1 ? "" : ",").append("{\"function\":\"decide\",\"position\":").append(c).append(",\"id\":").append(c)
                .append(",\"source\":{\"question_identity\":\"").append(source.questionIdentity()).append("\",\"backend\":\"stub\",\"model\":\"").append(source.model())
                .append("\"},\"status\":\"answered\",\"answer\":true,\"probability\":0.9}");
            json.append("],\"key\":[");
            for (int c = 1; c <= count; c++) json.append(c == 1 ? "" : ",").append("{\"case_id\":").append(c).append(",\"question_identity\":\"").append(source.questionIdentity())
                .append("\",\"gold\":").append(c % 2 == 0).append("}");
            json.append("]}");
            var results = client.call(JsonValue.parse(json.toString()));
            var reader = Thread.ofVirtual().start(() -> { try { results.toList(); } catch (RuntimeException ignored) { } });
            // The client counts the audit once it runs, after the request is read.
            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(120);
            while (client.usage().activeCalls().signum() == 0) {
                check(reader.isAlive(), "the read ended before the audit ran");
                check(System.nanoTime() < deadline, "the audit did not start in two minutes");
                Thread.sleep(5);
            }
            var stop = new java.util.concurrent.atomic.AtomicBoolean();
            var longest = new java.util.concurrent.atomic.AtomicLong();
            var counter = Thread.ofVirtual().start(() -> {
                long last = System.nanoTime();
                while (!stop.get()) {
                    try { Thread.sleep(1); } catch (InterruptedException error) { return; }
                    long now = System.nanoTime();
                    longest.accumulateAndGet(now - last, Math::max);
                    last = now;
                }
            });
            long begun = System.nanoTime();
            var closer = Thread.ofVirtual().start(results::close);
            closer.join();
            long took = System.nanoTime() - begun;
            stop.set(true); counter.join(); reader.join();
            System.out.println("closing a busy audit took " + took / 1_000_000 + " ms; another virtual thread stalled " + longest.get() / 1_000_000 + " ms");
            // The close's cancel wakes the read and the free returns at once, though the audit runs on.
            check(took < TimeUnit.MILLISECONDS.toNanos(500), "the close waited " + took / 1_000_000 + " ms for the audit");
            check(longest.get() < TimeUnit.MILLISECONDS.toNanos(250), "closing a busy audit stopped other virtual threads");
        }
    }

    public static void main(String[] args) throws Exception {
        check("1".equals(System.getProperty("jdk.virtualThreadScheduler.parallelism")), "Run with one virtual-thread carrier");
        openStreams();
        rowsPerSecond();
        virtualThreads();
        closingBusyAudit();
        System.out.println("Java layer starts no threads of its own and frees virtual-thread carriers");
    }
}
