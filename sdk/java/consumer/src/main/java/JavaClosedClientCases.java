import dev.thinkthen.*;

/** A closed Java client keeps its last usage and refuses calls with the library's own error. */
public final class JavaClosedClientCases {
    private JavaClosedClientCases() {}
    private static void equal(Object actual, Object expected) {
        if (!actual.equals(expected)) throw new AssertionError("Expected " + expected + ", got " + actual);
    }
    public static void main(String[] args) {
        var client = ThinkThen.builder().backend(Backend.STUB).build();
        equal(client.decide("Ready?", "alpha").status(), Status.ANSWERED);
        // Close waits for the call's work, which can stop a moment after its last row.
        client.close();
        var before = client.usage();
        client.close();
        equal(client.usage(), before);
        equal(client.usage().activeCalls(), java.math.BigInteger.ZERO);
        try {
            client.decide("Ready?", "alpha");
            throw new AssertionError("closed ThinkThen must refuse a call");
        } catch (UsageException error) {
            equal(error.code(), "usage.closed");
        }
    }
}
