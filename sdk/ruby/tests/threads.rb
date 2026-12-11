# frozen_string_literal: true

require "rbconfig"
require_relative "cases"

def monotonic = Process.clock_gettime(Process::CLOCK_MONOTONIC)

# Feature: streams start no Ruby thread of the layer's own, and rows keep their speed.
def ruby_stream_threads
  ThinkThen::Client.open(backend: :stub) do |client|
    before = Thread.list.length
    streams = Array.new(100) { client.decide_each("Ready?", %w[first second]) }
    streams.each(&:next)
    added = Thread.list.length - before
    streams.each(&:close)
    puts "Ruby threads added by 100 open streams: #{added}"
    count = 20_000
    records = Array.new(count, "record")
    started = monotonic
    rows = client.decide_each("Ready?", records).count
    puts "Stub rows per second, records held in an Array: #{(count / (monotonic - started)).round}"
    equal(count, rows, "every held row arrives")
    started = monotonic
    rows = client.decide_each("Ready?", records.each).count
    puts "Stub rows per second, records from an Enumerator: #{(count / (monotonic - started)).round}"
    equal(count, rows, "every streamed row arrives")
    equal(0, added, "100 open streams add no Ruby threads")
  end
end

# Feature: records the caller holds go in the request, so a reader that pauses
# between rows pays for no part-filled batches.
def ruby_held_records_batch
  Backend.open("--guide-scenario", "yes") do |backend|
    ThinkThen::Client.open(backend: :systemone, url: backend.url, api_key: "synthetic-loopback-key", batch: 20) do |client|
      rows = 0
      client.decide_each("Ready?", Array.new(200) { |index| "record #{index}" }) do |row|
        rows += 1
        sleep 0.3 if row.position % 20 == 1
      end
      equal(200, rows, "every held record has a row")
      equal("10", backend.command("count"), "200 held records in batches of 20 make exactly 10 requests")
    end
  end
end

# Feature: a read that waits on the backend leaves the rest of Ruby running,
# and an interrupt ends the wait within a second as the layer's cancelled error.
def ruby_waiting_reads
  Backend.open("--held", "headers") do |backend|
    ThinkThen::Client.open(backend: :systemone, url: backend.url, api_key: "synthetic-loopback-key") do |client|
      stream = client.decide_each("Ready?", ["record"])
      reader = Thread.new { raises(ThinkThen::CancelledError) { stream.to_a } }
      equal("arrived", backend.command("arrived"), "the read waits on a held request")
      counter = 0
      counting = Thread.new { loop { counter += 1 } }
      sleep 0.2
      counting.kill.join
      assert(counter > 10_000, "another Ruby thread runs while a read waits (counted #{counter})")
      started = monotonic
      reader.raise(Interrupt)
      error = reader.value
      waited = monotonic - started
      puts format("Interrupt to cancelled error: %.3f seconds", waited)
      assert(waited < 1, "an interrupt ends the wait within a second, not #{waited}")
      equal(:"local.cancelled", error.code, "an interrupted wait is cancelled")
      assert(error.cause.is_a?(Interrupt), "the interrupt is the cause")
      assert(stream.closed?, "the interrupted stream is closed")
    end
  end
  output, status = Open3.capture2e(RbConfig.ruby, "-w", __FILE__, "ctrl-c")
  assert(status.success?, "Ctrl-C during a wait: #{output}")
  equal("cancelled", output.lines.last.strip, "Ctrl-C during a wait ends as the cancelled error")
end

# How long the block took, and the longest stretch in which another Ruby thread could not run.
def ticks_while
  ticks = []
  stop = false
  counter = Thread.new { until stop; ticks << monotonic; sleep 0.001; end }
  begun = monotonic
  yield
  ended = monotonic
  stop = true
  counter.join
  inside = [begun, *ticks.select { |tick| tick.between?(begun, ended) }, ended]
  [ended - begun, inside.each_cons(2).map { |earlier, later| later - earlier }.max]
end

# An audit the stub cannot stop part way, so its thread outlasts the close.
def busy_audit(client, count = 100_000)
  sample = client.decide("Ready?", "ready").source
  source = {"question_identity" => sample.question_identity, "backend" => "stub", "model" => sample.model}
  cases = (1..count).to_a
  client.call({
    "operation" => "audit",
    "manifest" => {"version" => 1, "question" => {"function" => "decide", "question" => "Ready?"}, "name" => nil,
                   "question_identity" => sample.question_identity, "function" => "decide", "backend" => "stub",
                   "model" => sample.model, "input_representation" => "text/v1", "offset_unit" => "utf8",
                   "expected_cases" => cases},
    "rows" => cases.map { |id| {"function" => "decide", "position" => id, "id" => id, "source" => source,
                                "status" => "answered", "answer" => true, "probability" => 0.9} },
    "key" => cases.map { |id| {"case_id" => id, "question_identity" => sample.question_identity, "gold" => id.even?} }
  })
end

# Wait until the client counts the audit, which runs once the request is read; fail if the
# read ends first or two minutes pass.
def until_running(client)
  deadline = monotonic + 120
  until client.usage.active_calls.positive?
    raise "the read ended before the audit ran" unless yield
    raise "the audit did not start in two minutes" if monotonic > deadline
    sleep 0.005
  end
end

# Feature: closing a call whose work still runs leaves other threads and fibers running.
def ruby_closing_busy_call
  require "async"
  ThinkThen::Client.open(backend: :stub) do |client|
    stream = busy_audit(client)
    reader = Thread.new { raises(ThinkThen::CancelledError) { stream.to_a } }
    until_running(client) { reader.alive? }
    took, longest = ticks_while do
      stream.cancel
      reader.join
    end
    puts format("Closing a busy audit took %.3f s; another thread stalled %.3f s", took, longest)
    assert(took < 0.5, "the close returned without waiting for the audit (#{took})")
    assert(longest < 0.25, "another thread runs while a busy call closes, stalled #{longest}")
    assert(stream.closed?, "the cancelled audit is closed")

    stream = busy_audit(client)
    ticks = []
    stop = false
    begun = ended = 0.0
    Async do |task|
      sibling = task.async { until stop; ticks << monotonic; sleep 0.001; end }
      reader = task.async do
        raises(ThinkThen::CancelledError) { stream.to_a }
        ended = monotonic
        stop = true
      end
      until_running(client) { reader.running? }
      begun = monotonic
      stream.cancel
      reader.wait
      sibling.wait
    end.wait
    inside = [begun, *ticks.select { |tick| tick.between?(begun, ended) }, ended]
    longest = inside.each_cons(2).map { |earlier, later| later - earlier }.max
    puts format("Closing a busy audit in a fiber took %.3f s; a sibling fiber stalled %.3f s", ended - begun, longest)
    assert(ended - begun < 0.5, "the close in a fiber returned without waiting for the audit (#{ended - begun})")
    assert(longest < 0.25, "a sibling fiber runs while a busy call closes, stalled #{longest}")
    assert(stream.closed?, "the cancelled audit is closed in a fiber")

    # External iteration reads inside the Enumerator's own fiber.
    stream = busy_audit(client)
    ticks = []
    stop = false
    Async do |task|
      sibling = task.async { until stop; ticks << monotonic; sleep 0.001; end }
      task.async do
        begun = monotonic
        stream.next
        stream.close
        ended = monotonic
        stop = true
      end.wait
      sibling.wait
    end.wait
    inside = [begun, *ticks.select { |tick| tick.between?(begun, ended) }, ended]
    longest = inside.each_cons(2).map { |earlier, later| later - earlier }.max
    puts format("stream.next on a busy audit in a fiber took %.3f s; a sibling fiber stalled %.3f s", ended - begun, longest)
    assert(longest < 0.25, "a sibling fiber runs while stream.next waits, stalled #{longest}")
  end
end

# Ctrl-C reaches the main thread while it waits on a held request.
if $PROGRAM_NAME == __FILE__
  isolated_ruby_environment do
    require "thinkthen"
    Backend.open("--held", "headers") do |backend|
      ThinkThen::Client.open(backend: :systemone, url: backend.url, api_key: "synthetic-loopback-key") do |client|
        signaller = Thread.new do
          backend.command("arrived")
          Process.kill("INT", Process.pid)
          monotonic
        end
        begin
          client.decide_each("Ready?", ["record"]).to_a
          abort "the held read finished"
        rescue ThinkThen::CancelledError => error
          waited = monotonic - signaller.value
          abort "Ctrl-C took #{waited} seconds" unless waited < 1
          abort "Ctrl-C lost its cause" unless error.cause.is_a?(Interrupt)
          puts "cancelled"
        end
      end
    end
  end
end
