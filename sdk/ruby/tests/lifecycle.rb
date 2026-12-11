# frozen_string_literal: true

# Feature: abandoned Ruby streams release native calls before their client closes.
def ruby_abandoned_streams
  ThinkThen::Client.open(backend: :stub) do |client|
    before = Thread.list
    token = ThinkThen::Cancel.new
    100.times do |index|
      stream = client.decide_each("Ready?", %w[first second], cancel: token)
      stream.next if index.even?
    end
    # The library ends a freed call's work on its own thread, so wait for the count to reach zero.
    deadline = Process.clock_gettime(Process::CLOCK_MONOTONIC) + 30
    until client.usage.active_calls.zero? || Process.clock_gettime(Process::CLOCK_MONOTONIC) > deadline
      GC.start
      sleep(0.05)
    end
    equal(0, client.usage.active_calls, "GC frees all native calls while the client stays open")
    (Thread.list - before).each(&:join)
    active = client.decide_each("Ready?", ["record"], cancel: token)
    GC.start
    token.cancel
    raises(ThinkThen::CancelledError) { active.to_a }
    assert(active.closed?, "retained live stream remains cancellable after GC")
    assert(token.cancelled?, "retained token remains usable after stream collection")
    assert(!client.closed?, "GC does not close the caller's client")
    assert(client.decide("Ready?", "record").answered?, "client remains usable after stream collection")
  end
end

# Feature: killing a reading thread cancels its native call and ends its reader.
def ruby_killed_readers
  {each: proc { |stream| stream.to_a }, next: proc { |stream| stream.next }}.each do |name, read|
    Backend.open("--held", "headers") do |backend|
      ThinkThen::Client.open(backend: :systemone, url: backend.url, api_key: "synthetic-loopback-key") do |client|
        before = Thread.list
        stream = client.decide_each("Ready?", ["record"])
        worker = Thread.new { read.call(stream) }
        equal("arrived", backend.command("arrived"), "#{name} read reaches the backend")
        worker.kill
        assert(worker.join(10), "#{name} read outlives Thread#kill")
        equal("closed", backend.command("closed"), "#{name} kill cancels the native call")
        assert(stream.closed?, "#{name} kill closes the stream")
        equal([], Thread.list - before, "#{name} kill ends the reader thread")
      end
    end
  end
end

# Feature: close returns while a reader waits on caller input, and that reader cleans up later.
def ruby_close_during_input
  [:stream, :client].each do |closing|
    ThinkThen::Client.open(backend: :stub) do |client|
      before = Thread.list
      waiting, release = Queue.new, Queue.new
      records = Enumerator.new do |output|
        waiting << true
        output << release.pop
      end
      stream = client.decide_each("Ready?", records)
      worker = Thread.new { raises(ThinkThen::UsageError) { stream.to_a } }
      begin
        waiting.pop
        closer = Thread.new { closing == :stream ? stream.close : client.close }
        assert(closer.join(10), "#{closing} close waits for caller input")
        assert(stream.closed?, "#{closing} close releases the native call")
      ensure
        release << "late"
        worker.join
      end
      equal(:"usage.closed", worker.value.code, "late input finds the call closed")
      equal([], Thread.list - before, "the reader leaves no thread behind")
    end
  end
end

# Feature: questions and toolboxes need no backend, so they open no client and a broken
# configuration file, which every client reads, cannot stop them.
def ruby_single_admission
  Dir.mktmpdir("thinkthen-broken-config-") do |home|
    Dir.mkdir(File.join(home, "thinkthen"))
    File.write(File.join(home, "thinkthen", "config.json"), "{")
    environment = {"XDG_CONFIG_HOME" => home}
    client = 'require "thinkthen"; begin; ThinkThen::Client.open(backend: :stub) {}; rescue ThinkThen::UsageError => e; print e.code; end'
    output, status = Open3.capture2e(environment, RbConfig.ruby, "-w", "-e", client)
    assert(status.success?, output)
    equal("usage.settings", output, "a client reads the broken configuration file")
    questions = <<~'RUBY'
      require "thinkthen"
      box = ThinkThen::Toolbox.new(questions: {ready: ThinkThen::DecideQuestion.new("Ready?")})
      print ThinkThen::Toolbox.from_json(box.to_json).decide(:ready).value.fetch("question")
    RUBY
    output, status = Open3.capture2e(environment, RbConfig.ruby, "-w", "-e", questions)
    assert(status.success?, output)
    equal("Ready?", output, "questions and toolboxes open no client")
  end
end

# Feature: forked children refuse inherited clients and can create their own.
def ruby_fork_ownership
  return unless Process.respond_to?(:fork)
  ThinkThen::Client.open(backend: :stub) do |client|
    stream = client.decide_each("Ready?", ["record"])
    input, output = IO.pipe
    pid = fork do
      input.close
      begin
        [proc { client.decide("Ready?", "record") }, proc { client.close }, proc { stream.next }, proc { stream.close }].each do |operation|
          error = raises(IOError, &operation)
          assert(error.message.include?("create a client after fork"), "fork error explains recovery")
        end
        ThinkThen::Client.open(backend: :stub) { |child| assert(child.decide("Ready?", "record").answered?, "child owns its new client") }
        output.write("ok")
      rescue Exception => error
        output.write(error.full_message)
      ensure
        output.close
        exit! 0
      end
    end
    output.close
    equal("ok", input.read, "child refuses parent ownership")
    Process.wait(pid)
    assert(stream.next.answered?, "parent keeps its call")
    stream.close
  ensure
    input&.close
    output&.close unless output&.closed?
  end
end
