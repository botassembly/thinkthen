import dev.thinkthen.Backend;
import dev.thinkthen.SetupException;
import dev.thinkthen.ThinkThen;

/** Run in a fresh JVM with the shared incompatible-ABI engine packaged in the JAR. */
public final class JavaAbiRefusalCases {
    private JavaAbiRefusalCases() {}

    public static void main(String[] args) {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            client.decide("Ready?", "alpha");
            throw new AssertionError("The loader accepted an incompatible engine ABI");
        } catch (SetupException error) {
            JavaApiCases.equal(error.code(), "usage.abi", "loader refuses incompatible ABI with a typed code");
        }
    }
}
