import dev.thinkthen.*;
import java.net.URI;
import java.time.Duration;
import java.util.ArrayList;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** Feature: one client starts every active call while earlier replies remain held, and gives back the pool threads it borrowed. */
public final class JavaConcurrencyCases {
    private JavaConcurrencyCases() {}
    // Feature: records the caller holds go to the library whole, so a reader that pauses pays for no extra batches.
    static void heldRecordsFillEveryBatch() throws Exception {
        var records = java.util.stream.IntStream.range(0,200).mapToObj(index -> "record " + index).toList();
        try (var fixture = new BackendFixture("guide:yes");
             var client = ThinkThen.builder().backend(Backend.SYSTEMONE).url(URI.create(fixture.base())).apiKey("loopback-only").batch(20)
                 .retry(RetryPolicy.builder().maxRetries(0).build()).build();
             var rows = client.decideStream("Ready?", records)) {
            int read = 0;
            for (var iterator = rows.iterator(); iterator.hasNext(); read++) {
                iterator.next();
                // Longer than the library's idle wait for more input.
                if (read % 20 == 0) Thread.sleep(150);
            }
            JavaApiCases.equal(read,200,"every held record gives a row");
            JavaApiCases.equal(fixture.command("count"),"10","200 held records in batches of 20 make 10 requests");
        }
    }
    public static void main(String[] args) throws Exception {
        heldRecordsFillEveryBatch();
        try (var fixture = new BackendFixture("headers");
             var client = ThinkThen.builder().backend(Backend.SYSTEMONE).url(URI.create(fixture.base()))
                 .apiKey("loopback-only").retry(RetryPolicy.builder().maxRetries(0)
                     .attemptTimeout(Duration.ofSeconds(60)).build()).build()) {
            var calls = new ArrayList<CompletableFuture<Row<Boolean,String>>>();
            long[] cancelledAt = {0};
            try {
                for (int i = 0; i < 8; i++) calls.add(client.async().decide("Ready?", "record " + i));
                var reader = java.util.concurrent.Executors.newSingleThreadExecutor(Thread.ofPlatform().daemon().factory());
                try {
                    var arrivals = reader.submit(() -> {
                        for (int i = 0; i < 8; i++) JavaApiCases.equal(fixture.command("arrived"),"arrived","every call reaches the backend");
                        return true;
                    });
                    // A hang guard only; arrival events, rather than elapsed time, prove concurrency.
                    JavaApiCases.check(arrivals.get(15,TimeUnit.SECONDS),"all calls arrived");
                } finally { reader.shutdownNow(); }
            } finally { cancelledAt[0] = System.nanoTime(); for (var call : calls) call.cancel(true); }
            for (int i = 0; i < calls.size(); i++) JavaApiCases.equal(fixture.command("closed"),"closed","every held call cancels");
            JavaApiCases.check(System.nanoTime()-cancelledAt[0] < TimeUnit.SECONDS.toNanos(2),"cancellation exceeded the socket deadline");
            JavaApiCases.equal(fixture.command("count"),"8","cancel sent another paid request");
            // Each waiting call borrowed a common-pool thread; cancelling gives them all back.
            JavaApiCases.check(java.util.concurrent.ForkJoinPool.commonPool().awaitQuiescence(10,TimeUnit.SECONDS),"borrowed pool threads did not return");
            JavaApiCases.equal(java.util.concurrent.ForkJoinPool.commonPool().getActiveThreadCount(),0,"a borrowed pool thread is still waiting");
        }
    }
}
