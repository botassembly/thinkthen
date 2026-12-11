# frozen_string_literal: true

require_relative "contract"

module ThinkThen
  # The general call: a request as JSON in, each result and every error as JSON out.
  module Native
    extend FFI::Library

    library = if FFI::Platform.windows?
                "thinkthen_ffi.dll"
              elsif FFI::Platform.mac?
                "libthinkthen_ffi.dylib"
              else
                "libthinkthen_ffi.so"
              end
    chosen = ENV.fetch(NativeContract::LIBRARY_VARIABLE, "")
    unless chosen.empty? || File.absolute_path?(chosen)
      raise SetupError.new(NativeContract::LIBRARY_PATH_MESSAGE, code: :"local.io")
    end
    path = chosen.empty? ? File.expand_path(library, __dir__ || ".") : chosen
    begin
      ffi_lib path
    rescue LoadError => error
      raise SetupError.new("cannot load native engine #{path}: #{error.message}", code: :"local.io")
    end

    # Bytes the library allocated: a pointer and a length.
    class Buffer < FFI::Struct
      layout :data, :pointer, :len, :size_t
    end

    begin
      attach_function :thinkthen_abi_version, [], :uint32
      attach_function :thinkthen_abi_compatible, [:uint32, :uint32], :uint8
      unless thinkthen_abi_compatible(NativeContract::ABI_VERSION, thinkthen_abi_version) != 0
        raise SetupError.new(NativeContract::ABI_MESSAGE, code: NativeContract::ABI_CODE)
      end
      # Every call that can wait releases Ruby's global lock while it waits.
      attach_function :thinkthen_general_client_open, [:pointer, :size_t, :pointer, :pointer], :int32, blocking: true
      attach_function :thinkthen_client_free, [:pointer], :void, blocking: true
      attach_function :thinkthen_general_open, [:pointer, :pointer, :size_t, :pointer, :pointer], :int32, blocking: true
      attach_function :thinkthen_general_send, [:pointer, :pointer, :size_t, :pointer], :int32, blocking: true
      attach_function :thinkthen_general_end_input, [:pointer], :void
      attach_function :thinkthen_general_next_within, [:pointer, :uint32, :pointer, :pointer], :int32, blocking: true
      attach_function :thinkthen_general_cancel, [:pointer], :void
      attach_function :thinkthen_general_free, [:pointer], :void, blocking: true
      attach_function :thinkthen_general_settled, [:pointer], :uint64
      attach_function :thinkthen_general_error, [:pointer, :size_t, :pointer], :int32
      attach_function :thinkthen_general_row_string, [:pointer, :size_t, :pointer, :pointer], :int32
      attach_function :thinkthen_buffer_free, [:pointer], :void
    rescue FFI::NotFoundError
      raise SetupError.new(NativeContract::ABI_MESSAGE, code: NativeContract::ABI_CODE)
    end

    OK, ENDED, NEEDS_INPUT, NOT_YET = 0, 1, 2, 3
    # Ruby's foreign calls cannot be woken, so a read waits this long at a time and
    # Ruby looks for an interrupt between waits.
    WAIT_MS = 20
    CLASSES = {"usage" => UsageError, "setup" => SetupError, "backend" => BackendError,
               "record" => FailedError, "cancelled" => CancelledError, "internal" => InternalError}.freeze

    # The process that made each handle. A forked child copies its parent's handles
    # but not the library's threads behind them, so only the maker frees one.
    MAKERS = {} #: Hash[Integer, Integer]

    def self.own(pointer)
      MAKERS[pointer.address] = Process.pid
      pointer
    end

    def self.mine?(pointer) = MAKERS.delete(pointer.address) == Process.pid

    class ClientPointer < FFI::AutoPointer
      def self.release(pointer)
        Native.thinkthen_client_free(pointer) if Native.mine?(pointer)
      end
    end

    class CallPointer < FFI::AutoPointer
      def self.release(pointer)
        Native.thinkthen_general_free(pointer) if Native.mine?(pointer)
      end
    end

    # The library's error report as the Ruby error its class names.
    def self.exception(report, rows = [])
      code, message, status = report.fetch("code").to_sym, report.fetch("message"), report["http_status"]
      klass = CLASSES.fetch(report["class"], LibraryError)
      return FailedError.new(message, code: code, http_status: status, rows: rows) if klass == FailedError || !rows.empty?
      klass.new(message, code: code, http_status: status)
    end

    # The error a layer raises itself, worded by the library; a site names a case the library
    # also refuses, so it words it as its own check does.
    def self.layer_error(code, function = nil, site: nil)
      request = {"code" => code, "language" => "ruby"}
      request["function"] = function.to_s if function
      request["site"] = site if site
      error = Buffer.new
      bytes(JSON.generate(request)) { |data, length| thinkthen_general_error(data, length, error) }
      exception(parse(take(error)))
    end

    def self.open_client(options)
      output = FFI::MemoryPointer.new(:pointer)
      error = Buffer.new
      status = bytes(options) { |data, length| thinkthen_general_client_open(data, length, output, error) }
      raise exception(parse(take(error))) unless status == OK
      ClientPointer.new(own(output.read_pointer))
    end

    # Open a general call; the caller owns the pointer.
    def self.open_call(client, request)
      output = FFI::MemoryPointer.new(:pointer)
      error = Buffer.new
      status = bytes(request) { |data, length| thinkthen_general_open(client, data, length, output, error) }
      raise exception(parse(take(error))) unless status == OK
      own(output.read_pointer)
    end

    # A row's text, from its JSON as the library gave it.
    def self.row_string(json)
      out, error = Buffer.new, Buffer.new
      status = bytes(json) { |data, length| thinkthen_general_row_string(data, length, out, error) }
      raise exception(parse(copy(error))) unless status == OK
      copy(out)
    ensure
      thinkthen_buffer_free(out) if out
      thinkthen_buffer_free(error) if error
    end

    # Wait for the call's next step: [:result, value, json], [:input], [:end] or [:failure, report].
    # A wait in a fiber with a scheduler sleeps through it, so other fibers run.
    def self.step(call)
      result, error = Buffer.new, Buffer.new
      scheduled = Fiber.scheduler && !Fiber.current.blocking?
      loop do
        case thinkthen_general_next_within(call, scheduled ? 0 : WAIT_MS, result, error)
        when OK
          json = copy(result)
          return [:result, parse(json), json]
        when NEEDS_INPUT then return [:input]
        when ENDED then return [:end]
        when NOT_YET then sleep(WAIT_MS / 1000.0) if scheduled
        else return [:failure, parse(copy(error))]
        end
      end
    ensure
      thinkthen_buffer_free(result) if result
      thinkthen_buffer_free(error) if error
    end

    def self.send_record(call, record)
      error = Buffer.new
      status = bytes(record) { |data, length| thinkthen_general_send(call, data, length, error) }
      raise exception(parse(take(error))) unless status == OK
    end

    # The one result of an operation that gives one, such as usage or describe. Without a
    # client the request names Ruby, so hints name Ruby's methods.
    def self.report(request, client = nil, code: "usage.argument")
      request = request.merge("language" => "ruby") unless client
      call = open_call(client, dump(request, code))
      outcome = Thread.handle_interrupt(Object => :immediate) { step(call) }
      kind, value = outcome[0], outcome[1]
      raise exception(value) if kind == :failure
      value
    rescue Interrupt
      thinkthen_general_cancel(call) if call
      raise layer_error("local.cancelled")
    ensure
      thinkthen_general_free(call) if call && mine?(call)
    end

    # Write a Ruby value as JSON, or raise code's error when it has no JSON form.
    def self.dump(value, code)
      JSON.generate(snapshot(value, {}), max_nesting: false).encode(Encoding::UTF_8)
    rescue StandardError, SystemStackError
      raise layer_error(code)
    end

    # A record as JSON, or nil when it has no JSON form.
    def self.record(value)
      JSON.generate(snapshot(value, {}), max_nesting: false).encode(Encoding::UTF_8)
    rescue StandardError, SystemStackError
      nil
    end

    # Bytes that are not JSON, which the library fails as a record in its own row.
    NOT_JSON = "\xFF".b.freeze

    # The request with the caller's records in it, or nil when one has no JSON form.
    def self.with_records(request, records)
      encoded = records.map { |value| record(value) || (return nil) }
      opening = request.delete_suffix("}")
      opening + (opening.end_with?("{") ? "" : ",") + "\"records\":[" + encoded.join(",") + "]}"
    end

    def self.snapshot(value, seen)
      case value
      when String then String.new(value)
      when Integer, Float, NilClass, TrueClass, FalseClass then value
      when Symbol then value.to_s
      when Array, Hash
        raise ArgumentError, "cyclic JSON value" if seen[value.object_id]
        seen[value.object_id] = true
        begin
          if value.is_a?(Array)
            Array.new(value).map { |entry| snapshot(entry, seen) }
          else
            members = Hash.new #: Hash[String, untyped]
            value.to_a.each_with_object(members) do |(key, entry), output|
              raise TypeError, "JSON keys must be strings" unless key.is_a?(String) || key.is_a?(Symbol)
              name = key.to_s
              raise ArgumentError, "String and Symbol keys name the same JSON member" if output.key?(name)
              output[name] = snapshot(entry, seen)
            end
          end
        ensure
          seen.delete(value.object_id)
        end
      else
        raise TypeError, "expected a JSON value or an object with to_h" unless value.respond_to?(:to_h)
        raise ArgumentError, "cyclic JSON value" if seen[value.object_id]
        seen[value.object_id] = true
        begin
          converted = value.to_h
          raise TypeError, "to_h must return a Hash" unless converted.is_a?(Hash)
          snapshot(converted, seen)
        ensure
          seen.delete(value.object_id)
        end
      end
    end

    def self.parse(value) = JSON.parse(value, max_nesting: false)

    def self.copy(buffer)
      return +"" if buffer[:data].null?
      buffer[:data].read_string_length(buffer[:len]).force_encoding(Encoding::UTF_8)
    end

    def self.take(buffer)
      copy(buffer)
    ensure
      thinkthen_buffer_free(buffer)
    end

    def self.bytes(value)
      memory = FFI::MemoryPointer.from_string(value)
      yield memory, value.bytesize
    ensure
      memory&.free
    end
  end
end
