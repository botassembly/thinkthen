package dev.thinkthen;

import com.fasterxml.jackson.databind.JsonNode;
import dev.thinkthen.internal.GeneralCall;
import dev.thinkthen.internal.NativeError;
import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Iterator;
import java.util.Map;
import java.util.Spliterator;
import java.util.Spliterators;
import java.util.StringJoiner;
import java.util.TreeMap;
import java.util.function.Consumer;
import java.util.stream.Stream;
import java.util.stream.StreamSupport;

/** A stream of rows over one general call, driven on the thread that reads it. */
final class Streams {
    private static final Cleaner CLEANER = Cleaner.create();
    private static final System.Logger LOG = System.getLogger("dev.thinkthen");
    /** A record the library reads as one that fails in its own row: these bytes are not JSON. */
    private static final byte[] INVALID = {(byte) 0xff};
    private Streams() {}

    /** The stream's call and input. Running it closes the call; it holds no other native state. */
    private static final class State implements Runnable {
        private ThinkThen client;
        private byte[] request;
        private Iterable<?> records;
        private Iterator<?> input;
        private GeneralCall call;
        private boolean closed;
        private long sent;
        private final boolean single;
        /** A filter asked for its failed rows, which it keeps for the error instead of showing. */
        private final boolean keptAndFailed;
        /** Each record sent and still needed, by position. */
        private final TreeMap<Long,Object> held = new TreeMap<>();
        private final Map<Long,Object> failed = new HashMap<>();
        State(ThinkThen client,byte[] request,Iterable<?> records,boolean single,boolean keptAndFailed) {
            this.client = client; this.request = request; this.records = records; this.single = single; this.keptAndFailed = keptAndFailed;
        }
        GeneralCall call() {
            GeneralCall opened;
            synchronized (this) {
                if (closed) throw Values.cancelled();
                if (call != null) return call;
                ThinkThen.checkCancellation();
                byte[] opening = held();
                // Encoding runs caller code, which a cancel may have outlasted.
                ThinkThen.checkCancellation();
                call = client.driver().open(opening);
                opened = call;
                request = null;
            }
            ThinkThen.attach(opened);
            LOG.log(System.Logger.Level.DEBUG,"Call opened");
            synchronized (this) {
                if (closed) throw Values.cancelled();
                return opened;
            }
        }
        /**
         * The request, with the records in it when the caller already holds them all. Records sent one
         * at a time are a stream to the library, which sends a part-filled batch when input pauses, so a
         * collection goes in whole. A record Java cannot write as JSON falls back to sending, where it
         * fails in its own row.
         */
        private byte[] held() {
            if (!(records instanceof java.util.Collection<?> collection)) return request;
            var joined = new StringJoiner(",",new String(request,0,request.length - 1,StandardCharsets.UTF_8) + ",\"records\":[","]}");
            for (Object value : collection) {
                String json = encode(value,client.codec());
                if (json == null || !written(value,json)) return request;
                joined.add(json);
            }
            for (Object value : collection) held.put(++sent,value);
            input = java.util.Collections.emptyIterator();
            records = null;
            return joined.toString().getBytes(StandardCharsets.UTF_8);
        }
        /**
         * Read the next step. A virtual thread, or a one-record call outside client.async(),
         * waits through the common pool, so its carrier stays free and an interrupt cancels it.
         */
        GeneralCall.Step read(GeneralCall target) {
            ThinkThen.checkCancellation();
            boolean handOff = !ThinkThen.inAsync() && (single || Thread.currentThread().isVirtual());
            return handOff ? target.nextInterruptibly() : target.next();
        }
        void send(GeneralCall target) {
            Iterator<?> iterator;
            ThinkThen owner;
            synchronized (this) {
                if (closed) throw Values.cancelled();
                owner = client;
                if (input == null) { input = records.iterator(); records = null; }
                iterator = input;
            }
            if (!iterator.hasNext()) { target.endInput(); return; }
            Object value = iterator.next();
            synchronized (this) {
                if (closed) throw Values.cancelled();
                held.put(++sent,value);
            }
            String json = encode(value,owner.codec());
            ThinkThen.checkCancellation();
            target.send(json == null ? INVALID : json.getBytes(StandardCharsets.UTF_8));
        }
        /** The record a row came from, or SHOWN_IN_ERROR for a failed filter row, whose record waits for the error. */
        synchronized Object take(JsonNode row) {
            long position = row.path("position").asLong(0);
            Object item = held.remove(position);
            if (!keptAndFailed || !"failed".equals(row.path("status").asText())) return item;
            failed.put(position,item);
            return SHOWN_IN_ERROR;
        }
        /** Drop every record the call has settled; read straight after each step. */
        void settle(GeneralCall target) {
            long settled = target.settled();
            synchronized (this) { held.headMap(settled,true).clear(); }
        }
        synchronized Object failed(long position) { return failed.remove(position); }
        @Override public void run() {
            GeneralCall closing;
            synchronized (this) {
                if (closed) return;
                closed = true;
                closing = call;
                held.clear(); failed.clear();
                client = null; request = null; records = null; input = null; call = null;
            }
            // Closing waits for a read in progress, so it holds no monitor a virtual thread would pin.
            if (closing != null) closing.close();
            LOG.log(System.Logger.Level.DEBUG,"Call closed");
        }
    }
    private static final Object SHOWN_IN_ERROR = new Object();

    /**
     * One record as JSON: text, null for a missing value, or a JSON record. A value Java cannot write
     * as JSON, or as UTF-8 since a lone surrogate would become "?", gives null and fails in its own row.
     */
    private static @org.jspecify.annotations.Nullable String encode(Object value,@org.jspecify.annotations.Nullable RecordCodec codec) {
        if (value == null || value instanceof JsonNull) return "null";
        String json;
        if (value instanceof String || builtIn(value)) {
            try { json = Values.stringify(normalize(value)); }
            catch (RuntimeException error) { return null; }
        } else if (codec == null) return null;
        else json = codec.toJson(value);
        return utf8(json) ? json : null;
    }
    /** Whether a record is one JSON value: a codec's text may not be, and then it is sent to fail in its own row. */
    private static boolean written(Object value,String json) {
        if (value == null || value instanceof JsonNull || value instanceof String || builtIn(value)) return true;
        try { Values.parse(json); return true; }
        catch (IllegalArgumentException error) { return false; }
    }
    private static boolean utf8(String text) { return StandardCharsets.UTF_8.newEncoder().canEncode(text); }
    private static boolean builtIn(Object value) {
        return value instanceof JsonValue || value instanceof Map<?,?> || value instanceof java.util.List<?> || value instanceof Number || value instanceof Boolean;
    }
    private static Object normalize(Object value) {
        if (value instanceof Double number && !Double.isFinite(number)
                || value instanceof Float floating && !Float.isFinite(floating)) throw new IllegalArgumentException("Nonfinite JSON number");
        if (value instanceof JsonValue json) return Values.parse(json.toString());
        if (value instanceof Map<?,?> map) {
            var copy = new java.util.LinkedHashMap<String,Object>();
            map.forEach((key,item) -> { if (!(key instanceof String text)) throw new IllegalArgumentException(); copy.put(text,normalize(item)); });
            return copy;
        }
        if (value instanceof java.util.List<?> list) return list.stream().map(Streams::normalize).toList();
        return value;
    }

    /** Pair a row with the record it came from. */
    private interface Decode<T> { T row(JsonNode row,Object item); }

    private static <T> Stream<T> stream(State state,Decode<T> decode) {
        var spliterator = new Spliterators.AbstractSpliterator<T>(Long.MAX_VALUE,Spliterator.ORDERED) {
            private boolean finished;
            @Override public Spliterator<T> trySplit() { return null; }
            @Override public boolean tryAdvance(Consumer<? super T> action) {
                if (finished) return false;
                try {
                    GeneralCall call = state.call();
                    while (true) {
                        var step = state.read(call);
                        if (step instanceof GeneralCall.End) { finished = true; state.run(); return false; }
                        var row = step instanceof GeneralCall.Result result ? Values.parse(result.json()) : null;
                        Object item = row == null ? null : state.take(row);
                        state.settle(call);
                        if (row == null) state.send(call);
                        else if (item != SHOWN_IN_ERROR) { action.accept(decode.row(row,item)); return true; }
                    }
                } catch (NativeError error) {
                    finished = true;
                    // A filter ends with one error that names every failed record.
                    var failure = error.failed().isEmpty() ? Values.error(error) : failedFilter(error,state,decode);
                    state.run();
                    LOG.log(System.Logger.Level.DEBUG,error.code());
                    throw failure;
                } catch (RuntimeException | Error error) {
                    finished = true; state.run();
                    throw error;
                } finally {
                    // Keep cleanup from racing the final native pull in a traversal.
                    Reference.reachabilityFence(this);
                }
            }
        };
        var stream = StreamSupport.stream(spliterator,false).onClose(state);
        // Iterators retain the spliterator after dropping their head stream.
        var cleanable = CLEANER.register(spliterator,state);
        return stream.onClose(cleanable::clean);
    }

    private static <T> FailedException failedFilter(NativeError error,State state,Decode<T> decode) {
        var rows = new java.util.ArrayList<Failed<?,?>>();
        for (String json : error.failed()) {
            var row = Values.parse(json);
            if (decode.row(row,state.failed(row.get("position").longValue())) instanceof Failed<?,?> failed) rows.add(failed);
        }
        var cause = new RowError(error.code(),error.getMessage(),error.httpStatus() == null ? java.util.OptionalInt.empty() : java.util.OptionalInt.of(error.httpStatus()));
        return new FailedException(cause,rows);
    }

    static <T,A,D extends Detail> Stream<Row<A,T>> rows(ThinkThen client,byte[] request,Iterable<? extends T> records,RowDecoder<A,D> decoder,boolean single) {
        var parsed = Values.parse(new String(request,StandardCharsets.UTF_8));
        var selected = decoder.forQuestion(parsed.get("question"));
        var state = new State(client,request,records,single,parsed.path("kept_and_failed").asBoolean());
        return stream(state,(row,original) -> {
            @SuppressWarnings("unchecked") T item = (T) original;
            return selected.row(row,item);
        });
    }
    /** Every result of one general call as JSON. The request carries any records. */
    static Stream<JsonValue> results(ThinkThen client,byte[] request) {
        // Not a collection: the request carries its own records, and nothing more is sent.
        Iterable<Object> none = java.util.Collections::emptyIterator;
        var state = new State(client,request,none,false,false);
        return stream(state,(result,original) -> Values.json(result));
    }
    static <T> Iterable<T> input(Stream<T> records) { return records::iterator; }
}
