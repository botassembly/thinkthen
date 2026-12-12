# frozen_string_literal: true

module ThinkThen
  class Client
    # Open a client. A block closes it reliably and returns the block result.
    def self.open(**settings)
      client = new(**settings)
      return client unless block_given?
      begin
        yield client
      ensure
        client.close
      end
    end
    # Open a client with optional backend settings and a RetryPolicy. Settings left out come from the environment.
    def initialize(backend: nil, model: nil, url: nil, api_key: nil, batch: nil, max_requests: nil, retry: nil)
      @mutex, @streams = Mutex.new, []
      @pid = Process.pid
      ThinkThen.send(:native)
      key = api_key.nil? || api_key.is_a?(RedactedKey) ? api_key : RedactedKey.new(api_key)
      @api_key = key
      policy = binding.local_variable_get(:retry)
      raise Native.layer_error("usage.argument") unless policy.nil? || policy.is_a?(RetryPolicy)
      settings = {"backend" => backend, "model" => model, "url" => url, "api_key" => key&.send(:secret), "batch" => batch,
                  "max_requests" => max_requests, "retry" => policy&.send(:seconds)}.compact
      options = Native.dump({"language" => "ruby", "offsets" => "code_points", "settings" => settings}, "usage.settings")
      Thread.handle_interrupt(Object => :never) { @pointer = Native.open_client(options) }
    end
    # The redacted key wrapper; its display never reveals the key.
    attr_reader :api_key
    def inspect = "#<ThinkThen::Client closed=#{closed?}>"
    alias to_s inspect
    # Close active calls and release this client. Repeated close calls are safe.
    def close
      check_process
      streams = @mutex.synchronize do
        @closed = true
        @streams.filter_map { |reference| reference.__getobj__ if reference.weakref_alive? }
      end
      streams.each(&:close)
      Thread.handle_interrupt(Object => :never) do
        @mutex.synchronize do
          if @pointer
            @usage = usage_of({"operation" => "usage", "settled" => true})
            @pointer.free
            @pointer = nil
          end
        end
      end
      nil
    end
    # Cumulative usage; after close returns the copied settled snapshot.
    def usage
      check_process
      @mutex.synchronize { @pointer ? usage_of({"operation" => "usage"}) : @usage }
    end
    # Whether this client has released its native engine.
    def closed? = @mutex.synchronize { @closed || !@pointer }
    # Run any operation the library offers, from a request such as {operation: "describe"}.
    # Yields each result as plain JSON values; records stream after any the request holds.
    def call(request, records = nil, cancel: nil, &block)
      check_process
      raise Native.layer_error("usage.argument") unless cancel.nil? || cancel.is_a?(Cancel)
      held = !(request.is_a?(Hash) && (request.key?("records") || request.key?(:records)))
      stream = open_stream(Native.dump(request, "usage.argument"), records, cancel, ->(value, _item, _json) { Values.freeze_copy(value) }, hold: held)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return a boolean answer row with its probability. A collection belongs in decide_each.
    def decide(question, record, threshold: UNSET, field: UNSET, name: nil, cancel: nil, yes_means: UNSET, no_means: UNSET)
      question = build_question(:decide, question, {yes_means: yes_means, no_means: no_means, threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :decide), name, cancel)
      single_result(stream)
    end
    # Yield one decide row per input. Without a block, return a closable Rows enumerator.
    def decide_each(question, records, threshold: UNSET, field: UNSET, name: nil, cancel: nil, yes_means: UNSET, no_means: UNSET, &block)
      question = build_question(:decide, question, {yes_means: yes_means, no_means: no_means, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return the selected label and its distribution. A collection belongs in choose_each.
    def choose(question, record, choices: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET)
      question = build_question(:choose, question, {descriptions: descriptions, choices: choices, threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :choose), name, cancel)
      single_result(stream)
    end
    # Yield one choose row per input. Without a block, return a closable Rows enumerator.
    def choose_each(question, records, choices: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET, &block)
      question = build_question(:choose, question, {descriptions: descriptions, choices: choices, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return the matching labels and their probabilities. A collection belongs in tag_each.
    def tag(question, record, labels: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET)
      question = build_question(:tag, question, {descriptions: descriptions, labels: labels, threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :tag), name, cancel)
      single_result(stream)
    end
    # Yield one tag row per input. Without a block, return a closable Rows enumerator.
    def tag_each(question, records, labels: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET, &block)
      question = build_question(:tag, question, {descriptions: descriptions, labels: labels, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return a normalized score and its level probabilities. A collection belongs in score_each.
    def score(question, record, levels: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET)
      question = build_question(:score, question, {descriptions: descriptions, levels: levels, field: field})
      stream = open_rows(question, single_record(record, :score), name, cancel)
      single_result(stream)
    end
    # Yield one score row per input. Without a block, return a closable Rows enumerator.
    def score_each(question, records, levels: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET, &block)
      question = build_question(:score, question, {descriptions: descriptions, levels: levels, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Yield only the original kept records, then raise once with failed results.
    def filter(question, records, threshold: UNSET, field: UNSET, name: nil, cancel: nil, yes_means: UNSET, no_means: UNSET, &block)
      question = build_question(:filter, question, {yes_means: yes_means, no_means: no_means, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel, filter: true)
      delivered = Enumerator.new do |output|
        begin
          stream.each { |row| output << row.item }
        ensure
          stream.close
        end
      end
      return delivered unless block
      delivered.each(&block)
      nil
    end
    # Yield ranked results, failed records last, retaining each caller-owned item.
    def rank(question, records, levels: UNSET, top: UNSET, field: UNSET, name: nil, cancel: nil, descriptions: UNSET, &block)
      question = build_question(:rank, question, {descriptions: descriptions, levels: levels, top: top, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return the matched span, or an answered nil when no span matches. A collection belongs in find_each.
    def find(question, record, threshold: UNSET, field: UNSET, name: nil, cancel: nil)
      question = build_question(:find, question, {threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :find), name, cancel)
      single_result(stream)
    end
    # Yield one find row per input. Without a block, return a closable Rows enumerator.
    def find_each(question, records, threshold: UNSET, field: UNSET, name: nil, cancel: nil, &block)
      question = build_question(:find, question, {threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return recognized names with character offsets and probabilities. A collection belongs in recognize_each.
    # A saved RecognizeQuestion may come first, in place of kinds.
    def recognize(question_or_record, record = UNSET, kinds: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil)
      question, record = leading_question(:recognize, question_or_record, record, {kinds: kinds, threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :recognize), name, cancel)
      single_result(stream)
    end
    def recognize_each(question_or_records, records = UNSET, kinds: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, &block)
      question, records = leading_question(:recognize, question_or_records, records, {kinds: kinds, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # A saved RelateQuestion may come first, in place of rules.
    def relate(question_or_record, record = UNSET, rules: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil)
      question, record = leading_question(:relate, question_or_record, record, {rules: rules, threshold: threshold, field: field})
      stream = open_rows(question, single_record(record, :relate), name, cancel)
      single_result(stream)
    end
    def relate_each(question_or_records, records = UNSET, rules: UNSET, threshold: UNSET, field: UNSET, name: nil, cancel: nil, &block)
      question, records = leading_question(:relate, question_or_records, records, {rules: rules, threshold: threshold, field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    # Return named child answer rows for the supplied questions. A collection belongs in annotate_each.
    def annotate(question, record, field: UNSET, name: nil, cancel: nil)
      question = build_question(:annotate, question, {field: field})
      stream = open_rows(question, single_record(record, :annotate), name, cancel)
      single_result(stream)
    end
    # Yield one annotate row per input. Without a block, return a closable Rows enumerator.
    def annotate_each(question, records, field: UNSET, name: nil, cancel: nil, &block)
      question = build_question(:annotate, question, {field: field})
      stream = open_rows(question, records, name, cancel)
      return stream unless block
      stream.each(&block)
      nil
    end
    private
    def single_result(stream)
      row = stream.next
      if row.failed?
        error = row.error
        raise FailedError.new(error.message, code: error.code, http_status: error.http_status, rows: [row])
      end
      row
    ensure
      stream.close
    end
    def single_record(record, function)
      if record.is_a?(Array) || record.respond_to?(:each) && !record.is_a?(Hash) && !record.is_a?(String) && !record.respond_to?(:to_h)
        raise Native.layer_error("usage.record-kind", function)
      end
      [record]
    end
    def check_process
      raise IOError, "client belongs to another process; create a client after fork" unless @pid == Process.pid
    end
    def usage_of(request)
      fields = Native.report(request, @pointer)
      tokens = ->(value) { TokenUsage.new(reported: value["reported"], unknown_attempts: value.fetch("unknown_attempts")) }
      Usage.new(attempts: fields.fetch("attempts"), responses: fields.fetch("responses"),
                status_retries: fields.fetch("status_retries"), connection_retries: fields.fetch("connection_retries"),
                request_body_bytes: fields.fetch("request_body_bytes"), active_attempts: fields.fetch("active_attempts"),
                active_calls: fields.fetch("active_calls"), input_tokens: tokens.call(fields.fetch("input_tokens")),
                output_tokens: tokens.call(fields.fetch("output_tokens")))
    end
    def build_question(function, question, options)
      check_process
      # @type var klass: untyped
      klass = ThinkThen.const_get("#{function.to_s.capitalize}Question")
      # @type var options: Hash[Symbol, untyped]
      options = options.reject { |_, value| value.equal?(UNSET) }
      if question.is_a?(Question)
        raise Native.layer_error("usage.function") unless question.is_a?(klass)
        raise Native.layer_error("usage.argument") unless options.empty?
        question
      elsif [:recognize, :relate].include?(function)
        klass.new(**options)
      else
        klass.new(question, **options)
      end
    end
    # Recognize and relate take their question first only when it is a saved one.
    def leading_question(function, first, second, options)
      return [build_question(function, nil, options), first] if second.equal?(UNSET)
      raise Native.layer_error("usage.argument") unless first.is_a?(Question)
      [build_question(function, first, options), second]
    end
    def open_rows(question, records, name, cancel, filter: false)
      raise Native.layer_error("usage.argument") unless records.respond_to?(:each) && !records.is_a?(Hash) && !records.is_a?(String)
      raise Native.layer_error("usage.argument") unless cancel.nil? || cancel.is_a?(Cancel)
      # @type var request: Hash[String, untyped]
      request = {"operation" => "ask", "question" => question.value}
      request["name"] = name unless name.nil?
      # A filter gives its failed rows in place, so each record it settles can be dropped.
      request["kept_and_failed"] = true if filter
      decode = ->(value, item, json) { Row.variant(value, question: question, item: item, json: json) }
      open_stream(Native.dump(request, "usage.question"), records, cancel, decode, filter: filter)
    end
    def open_stream(request, records, cancel, decode, hold: true, filter: false)
      stream = Rows.new(self, request, records, cancel, decode, hold: hold, filter: filter)
      @mutex.synchronize do
        raise Native.layer_error("usage.closed") if @closed || !@pointer
        @streams.reject! { |reference| !reference.weakref_alive? }
        @streams << WeakRef.new(stream)
      end
      stream
    rescue Exception
      stream&.close
      raise
    end
    def admit(request)
      @mutex.synchronize do
        raise Native.layer_error("usage.closed") if @closed || !@pointer
        Native.open_call(@pointer, request)
      end
    end
    def forget(stream) = @mutex.synchronize { @streams.reject! { |reference| !reference.weakref_alive? || reference.__getobj__.equal?(stream) } }
  end
end
