#include <thinkthen/thinkthen.hpp>
#include <thinkthen.h>
#include <cassert>
#include <atomic>
#include <chrono>
#include <ranges>
#include <cstdint>
#include <exception>
#include <iostream>
#include <string>
#include <thread>
#include <vector>

namespace tt = thinkthen;

static std::string code_name(std::error_code code) {
    return thinkthen_code_name(code.value());
}

/* The runner supplies isolated configuration, a loopback URL and the selected
 * wire format. The public settings use an explicit synthetic key. No test
 * requires real credentials or a remote host.
 */
static tt::settings settings(const char* wire, const char* url) {
    const std::string backend = wire;
    assert(backend == "systemone" || backend == "openai");
    tt::settings value;
    value.backend = backend == "systemone" ? tt::backend::systemone : tt::backend::openai;
    value.url = url;
    value.api_key = decltype(value.api_key){"explicit-synthetic-consumer-key"};
    value.batch = 1;
    value.retry = tt::retry_policy{0, std::chrono::milliseconds{1}, std::chrono::milliseconds{120000}};
    return value;
}

/* Feature: both wires map to the same typed answer/detail with full precision.
 * The reviewed loopback reply selects billing with this exact binary double.
 * It sends the provider's ordinary reply shape, never a prebuilt public row.
 */
static void typed_wire_projection(const tt::settings& config) {
    auto capped_config = config;
    capped_config.max_requests = 0;
    tt::client capped(capped_config);
    try { (void)capped.decide(tt::decide{"Ready?"}, "evidence"); assert(false); }
    catch (const tt::failed&) {assert(false);}
    catch (const tt::error& failure) { assert(std::string(thinkthen_code_name(failure.code().value())) == "local.request-limit"); }
    tt::client owner(config);
    const auto row = owner.choose(tt::choose<>{"Which team?", {"billing", "shipping"}},
                                  tt::text{"refund please"});
    constexpr double expected_probability = 0.7000000000000001;
    assert(row.status() == tt::status::answered && row.position() == 1);
    assert(row.answer() == "billing");
    assert(row.probability() && *row.probability() == expected_probability);
    assert(row.error() == nullptr);
    const auto detail = row.detail();
    assert(detail && detail->labels.size() == 2);
    assert(detail->labels.at("billing") == expected_probability);
    const auto used = owner.usage();
    assert(used.attempts == 1 && used.responses == 1 && used.request_body_bytes > 0);
}

/* Feature: exhausted record attempts remain rows and terminate normally. */
static void failed_stream(const tt::settings& config) {
    tt::client owner(config);
    std::size_t count = 0;
    for (const auto& row : owner.decide_each(tt::decide{"Ready?"},
            std::vector<tt::record>{tt::owned_text{"first"}, tt::owned_text{"second"}})) {
        assert(row.status() == tt::status::failed);
        assert(row.position() == ++count);
        assert(!row.probability() && row.error());
        try{(void)row.answer();assert(false);}catch(const tt::failed&){}
        assert(code_name(row.error()->code()) == "backend.transport");
    }
    assert(count == 2);
}

/* Feature: cancellation from another thread produces one library error.
 * The parent sends c only after the actual loopback request has arrived.
 * It then observes connection closure before completing the fixture.
 */
static void cancelled_stream(const tt::settings& config, std::size_t read_bound = 0) {
    tt::client owner(config);
    std::atomic<std::size_t> consumed{0};
    auto rows = read_bound ? owner.decide_each(tt::decide{"Ready?"}, [&]() -> std::optional<tt::record> {
        assert(++consumed <= read_bound);
        return tt::owned_text{"evidence"};
    }) : owner.decide_each(tt::decide{"Ready?"}, std::vector<tt::record>{tt::owned_text{"evidence"}});
    auto stop = rows.cancel_handle();
    std::exception_ptr failure;
    std::size_t published = 0;
    std::thread driver([&] {
        try {
            for (const auto& row : rows) { (void)row; ++published; }
        } catch (...) { failure = std::current_exception(); }
    });
    assert(std::cin.get() == 'c');
    stop.request_cancel();
    stop.request_cancel();
    driver.join();
    assert(published == 0 && failure);
    try { std::rethrow_exception(failure); }
    catch (const tt::error& error) { assert(code_name(error.code()) == "local.cancelled"); }
    for (int attempt = 0; attempt != 2; ++attempt) {
        bool threw = false;
        try { (void)rows.next(); }
        catch (const tt::error& error) {
            threw = true;
            assert(code_name(error.code()) == "local.cancelled");
        }
        assert(threw);
    }
    rows.close();
    assert(!rows.next());
}

/* Feature: a reader that takes its time over rows pays for no extra backend requests,
 * whether the records were held or made one at a time. The runner counts the requests.
 */
static void slow_reader(tt::settings config, bool held) {
    config.batch = 20;
    tt::client owner(config);
    std::vector<std::string> texts;
    for (int n = 1; n <= 200; ++n) texts.push_back("message " + std::to_string(n));
    const auto read_slowly = [](auto&& rows) {
        std::uint64_t read = 0;
        for (const auto& row : rows) {
            assert(row.position() == ++read && row.answered());
            // Longer than the 100 ms a stream waits before it sends a part-filled batch.
            if (read % 20 == 1) std::this_thread::sleep_for(std::chrono::milliseconds{150});
        }
        assert(read == 200);
    };
    std::size_t next = 0;
    if (held) read_slowly(owner.decide_each(tt::decide{"Ready?"}, texts));
    else read_slowly(owner.decide_each(tt::decide{"Ready?"}, [&]() -> std::optional<tt::record> {
        if (next == texts.size()) return std::nullopt;
        return tt::owned_text{texts[next++]};
    }));
}

/* Feature: each class of error the library gives reaches C++ as its own type.
 * The runner's backend refuses every request with 401. Internal has no case a caller can reach.
 */
static void error_classes(const tt::settings& config) {
    auto broken = config;
    broken.batch = 0;
    try { tt::client refused(broken); (void)refused.decide(tt::decide{"Ready?"}, "evidence"); assert(false); }
    catch (const tt::usage_error& error) { assert(error.error_class() == "usage"); }
    auto keyless = config;
    keyless.api_key = {};
    try { tt::client unready(keyless); (void)unready.decide(tt::decide{"Ready?"}, "evidence"); assert(false); }
    catch (const tt::setup_error& error) { assert(error.error_class() == "setup"); }
    tt::client owner(config);
    try { for (const auto& row : owner.decide_each(tt::decide{"Ready?"}, std::vector<std::string>{"evidence"})) (void)row; assert(false); }
    catch (const tt::backend_error& error) { assert(error.error_class() == "backend" && error.http_status() == 401); }
    try { (void)owner.decide(tt::decide{"Ready?"}, ""); assert(false); }
    catch (const tt::failed& error) { assert(error.error_class() == "record"); }
    std::stop_source stop;
    auto stoppable = config;
    stoppable.stop = stop.get_token();
    stop.request_stop();
    tt::client stopped(stoppable);
    try { (void)stopped.decide(tt::decide{"Ready?"}, "evidence"); assert(false); }
    catch (const tt::cancelled_error& error) { assert(error.error_class() == "cancelled"); }
}

/* A record that counts how many copies of it are alive. */
struct counted {
    static inline std::atomic<int> alive{0};
    std::string text;
    explicit counted(std::string value) : text(std::move(value)) { ++alive; }
    counted(const counted& other) : text(other.text) { ++alive; }
    counted(counted&& other) noexcept : text(std::move(other.text)) { ++alive; }
    counted& operator=(const counted&) = default;
    counted& operator=(counted&&) noexcept = default;
    ~counted() { --alive; }
};
[[maybe_unused]] static tt::record to_record(const counted& value) { return tt::owned_text{value.text}; }

/* Feature: a filter over records made as it goes frees each declined record at the next kept
 * row, which settles every record below it, keeps each failed record for the error, and keeps
 * nothing after. The runner keeps records that say "keep" and declines the rest; record 15 is
 * empty, so it fails.
 */
static void declined_records_held(const tt::settings& config) {
    tt::client owner(config);
    auto records = std::views::iota(1, 41) | std::views::transform([](int n) {
        return counted(n == 15 ? "" : (n % 10 == 0 ? "keep " : "drop ") + std::to_string(n));
    });
    {
        auto kept = owner.filter_each(tt::filter{"Should it stay?"}, records);
        int seen = 0;
        try {
            for (const auto& record : kept) {
                seen += 10;
                assert(record.text == "keep " + std::to_string(seen));
                // This record is held, the failed one once a kept row is past it, and at most
                // the records after this one, still in flight; every other record below is gone.
                const int failed = seen > 15 ? 1 : 0;
                assert(counted::alive >= 1 + failed);
                assert(counted::alive <= 1 + failed + (40 - seen));
            }
            assert(false);
        } catch (const tt::filter_error<counted>& failure) {
            assert(failure.rows().size() == 1);
            assert(failure.rows()[0].position() == 15 && failure.rows()[0].item().text.empty());
        }
        assert(seen == 40);
    }
    assert(counted::alive == 0);
}

/* Feature: a filter whose backend fails every record throws the filter error, a tt::failed
 * holding every failed row, and not a backend error. The runner's backend answers 503.
 */
static void filter_backend_failure(const tt::settings& config) {
    tt::client owner(config);
    const std::vector<std::string> texts{"first", "second"};
    try {
        for (const auto& kept : owner.filter_each(tt::filter{"Ready?"}, texts)) { (void)kept; assert(false); }
        assert(false);
    } catch (const tt::filter_error<std::string>& failure) {
        assert(failure.rows().size() == 2);
        assert(failure.rows()[0].item() == "first" && failure.rows()[1].item() == "second");
    }
}

/* Feature: closing a call still waiting on the backend stops no other work. The runner's
 * backend holds every reply; it sends c once the call's request has arrived.
 */
static void close_while_waiting(const tt::settings& config) {
    tt::client held(config);
    tt::settings offline;
    offline.backend = tt::backend::stub;
    tt::client beside(offline);
    std::atomic<std::uint64_t> done{0};
    std::atomic<bool> stop{false};
    std::thread worker([&] {
        while (!stop) { assert(beside.decide(tt::decide{"Ready?"}, "evidence").position() == 1); ++done; }
    });
    const auto progress = [&] {
        const auto from = done.load();
        while (done == from) std::this_thread::yield();
    };
    {
        auto rows = held.decide_each(tt::decide{"Ready?"}, std::vector<std::string>{"evidence"});
        assert(std::cin.get() == 'c');
        progress();
        rows.close();
    }
    progress();
    stop = true;
    worker.join();
}

/* Feature: a read waiting on the backend, and a call closing, stop no other work.
 * The runner's backend holds every reply; a stub client works beside it.
 */
static void other_work(const tt::settings& config) {
    tt::client held(config);
    tt::settings offline;
    offline.backend = tt::backend::stub;
    tt::client beside(offline);
    auto rows = held.decide_each(tt::decide{"Ready?"}, std::vector<std::string>{"evidence"});
    auto stop = rows.cancel_handle();
    std::atomic<bool> done{false};
    std::thread reader([&] {
        try { for (const auto& row : rows) (void)row; } catch (const tt::cancelled_error&) {}
        done = true;
    });
    for (int n = 0; n != 3; ++n) assert(beside.decide(tt::decide{"Ready?"}, "evidence").position() == 1);
    assert(!done);
    stop.request_cancel();
    reader.join();
    std::thread closer([moved = std::move(rows)]() mutable { moved.close(); });
    for (int n = 0; n != 3; ++n) assert(beside.decide(tt::decide{"Ready?"}, "evidence").position() == 1);
    closer.join();
}

int main(int argc, char** argv) {
    assert(argc >= 2);
    const std::string mode = argv[1];
    assert(argc == 4 || (argc == 5 && mode == "read-ahead"));
    const auto config = settings(argv[2], argv[3]);
    if (mode == "projection") typed_wire_projection(config);
    else if (mode == "slow-reader" || mode == "slow-source") slow_reader(config, mode == "slow-reader");
    else if (mode == "classes") error_classes(config);
    else if (mode == "declined") declined_records_held(config);
    else if (mode == "other-work") other_work(config);
    else if (mode == "filter-failure") filter_backend_failure(config);
    else if (mode == "close-waiting") close_while_waiting(config);
    else if (mode == "failed-stream") failed_stream(config);
    else { assert(mode == "cancel" || mode == "read-ahead"); cancelled_stream(config, mode == "read-ahead" ? std::stoull(argv[4]) : 0); }
}
