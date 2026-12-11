import dev.thinkthen.*;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Outside-in Java interface contracts against the packaged stub engine. */
public final class JavaInterfaceCases {
    private JavaInterfaceCases() {}
    private static void check(boolean value, String claim) { if (!value) throw new AssertionError(claim); }
    // Feature: the general call runs an operation with no typed method and passes its results on whole.
    static void generalCall() {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            client.decide("Ready?", "alpha");
            try (var results = client.call(JsonValue.parse("{\"operation\":\"describe\"}"))) {
                var report = (JsonObject) results.toList().getFirst();
                check(report.values().get("operations") instanceof JsonArray operations && !operations.values().isEmpty(), "describe lists the operations");
            }
            try (var results = client.call(JsonValue.parse("{\"operation\":\"usage\"}"))) {
                var usage = results.toList();
                check(usage.size() == 1 && usage.getFirst() instanceof JsonObject value && value.values().containsKey("attempts"), "usage reads through the general call");
            }
            try (var results = client.call(JsonValue.parse("{\"operation\":\"ask\",\"question\":{\"function\":\"decide\",\"question\":\"Ready?\"},\"records\":[\"alpha\",\"beta\"]}"))) {
                var rows = results.map(row -> ((JsonObject) row).values().get("position").toString()).toList();
                check(rows.equals(List.of("1", "2")), "ask through the general call gives a row per record");
            }
            // A kept-only ask through the general call ends with the failed records' error.
            try (var results = client.call(JsonValue.parse("{\"operation\":\"ask\",\"kept_only\":true,\"question\":{\"function\":\"filter\",\"question\":\"Ready?\"},\"records\":[null,\"ready\"]}"))) {
                results.toList(); throw new AssertionError("a kept-only call hid its failed record");
            } catch (FailedException expected) { check(expected.code().equals("record.missing"), "kept-only general call failure code"); }
            try (var results = client.call(JsonValue.parse("{\"operation\":\"absent\"}"))) {
                results.toList(); throw new AssertionError("an unknown operation was accepted");
            } catch (UsageException expected) { }
        }
    }
    public static void main(String[] args) {
        try (var client = ThinkThen.builder().backend(Backend.STUB).build()) {
            boolean isRefund = client.decide("Refund?", "Please refund my order").answer();
            check(isRefund || !isRefund, "decide exposes its Boolean answer");
            var needsReview = client.decide("Refund?", "Please refund my order", DecideOptions.builder().threshold(Threshold.band(0.000001,1)).build());
            check(needsReview.isUnsure(), "band produces an unsure row");
            try { needsReview.answer(); throw new AssertionError("unsure must throw"); }
            catch (UnsureException expected) { check(expected.probability() == needsReview.probability().orElseThrow(), "unsure exception carries probability"); }
            // A class Java cannot write as JSON without a RecordCodec fails in its own row.
            try { client.decide("Ready?",new Object()); throw new AssertionError("a record without a codec was answered"); }
            catch (FailedException expected) { check(expected.code().equals("record.invalid"), "a record without a codec is record.invalid"); }
            for (Object input : List.of(List.of("a"), new String[]{"a"}, java.util.stream.Stream.of("a"), List.of("a").iterator())) {
                try { client.decide("Ready?",input); throw new AssertionError("single call accepted " + input.getClass()); }
                catch (UsageException expected) { check(expected.getMessage().contains("decideStream"), "single call names the many-record function"); }
            }
            // Feature: a threshold of infinity or NaN gets the core's refusal.
            for (Threshold nonfinite : List.<Threshold>of(Threshold.cut(Double.NaN),Threshold.cut(Double.POSITIVE_INFINITY),Threshold.band(0.2,Double.POSITIVE_INFINITY))) {
                try { client.decide("Ready?","alpha",DecideOptions.builder().threshold(nonfinite).build()); throw new AssertionError("accepted " + nonfinite); }
                catch (UsageException expected) { check(expected.code().equals("usage.threshold"), nonfinite + " gave " + expected.code()); }
            }
            List<String> records = Arrays.asList(null,"first","second",null,"third");
            var kept = new ArrayList<String>();
            try (var complaints = client.filter("Ready?",records,FilterOptions.builder().threshold(Threshold.cut(0.000001)).build())) {
                complaints.forEach(kept::add);
                throw new AssertionError("failed records must raise after kept items");
            } catch (FailedException expected) {
                check(expected.rows().size() == 2, "one exception carries every failed row");
                check(expected.rows().get(0).position() == 1 && expected.rows().get(1).position() == 4, "failed rows retain input positions");
            }
            check(kept.size() == 3, "all nonmissing positive items arrive before the failure");
            check(kept.equals(List.of("first","second","third")), "filter returns original positives before failure");
            var descriptions = Map.of("billing","Invoices and refunds","shipping","Delivery and parcels");
            var route = client.choose("Which team?","refund",List.of("billing","shipping"),ChooseOptions.builder().descriptions(descriptions).build());
            check(route.isAnswered(), "label descriptions reach the shared engine");
            var refund = client.decide("Refund?","refund",DecideOptions.builder().yesMeans("Requests money back").noMeans("Does not request money back").build());
            check(refund.isAnswered(), "yes and no descriptions reach the shared engine");
            var priority = RankQuestion.of("Priority?",List.of("low","high"),RankOptions.builder().descriptions(Map.of("high","Urgent")).build());
            String describedIdentity;
            try (var ranked = client.rank(priority,List.of("alpha","beta"))) {
                var output = ranked.toList();
                check(output.size() == 2 && output.stream().allMatch(Row::isAnswered), "rank descriptions reach the packaged engine");
                describedIdentity = output.getFirst().source().orElseThrow().questionIdentity();
            }
            try (var ranked = client.rank("Priority?",List.of("alpha","beta"),List.of("low","high"))) {
                check(!describedIdentity.equals(ranked.findFirst().orElseThrow().source().orElseThrow().questionIdentity()), "rank descriptions contribute to question identity");
            }
            var saved = Toolbox.builder().put("priority",priority).build().toJson();
            check(saved.contains("Urgent"), "saved rank questions retain level descriptions");
            try (var ranked = client.rank(Toolbox.fromJson(saved).rank("priority"),List.of("alpha","beta"))) {
                check(describedIdentity.equals(ranked.findFirst().orElseThrow().source().orElseThrow().questionIdentity()), "saved rank descriptions survive typed admission");
            }
            var questions = AnnotationQuestions.builder().put("z_first",DecideQuestion.of("Ready?"))
                .put("a_second",DecideQuestion.of("Ready?" )).put("m_third",DecideQuestion.of("Ready?")).build();
            var triage = client.annotate(questions,"alpha").answer();
            check(List.copyOf(triage.entries().keySet()).equals(List.of("z_first","a_second","m_third")), "annotation names retain caller order");
            try { AnnotationQuestions.builder().put("same",DecideQuestion.of("Ready?")).put("same",DecideQuestion.of("Ready?")); throw new AssertionError("duplicate annotation names must not overwrite"); }
            catch (IllegalArgumentException expected) { }
            var taxonomy = new LinkedHashMap<String,String>();
            taxonomy.put("z_first","first"); taxonomy.put("a_second","second"); taxonomy.put("m_third","third");
            var choice = client.choose("Which?","alpha",List.copyOf(taxonomy.keySet()),ChooseOptions.builder().descriptions(taxonomy).build());
            check(List.copyOf(((LabelDetail) choice.detail()).labels().keySet()).equals(List.copyOf(taxonomy.keySet())), "probability map retains label order");
        }
        generalCall();
        System.out.println("Java stub interface contracts pass");
    }
}
