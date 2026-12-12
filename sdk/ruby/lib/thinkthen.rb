# frozen_string_literal: true

require "json"
require "ffi"
require "weakref"
require_relative "thinkthen/version"
require_relative "thinkthen/contract"

module ThinkThen
  UNSET = Object.new.freeze
  private_constant :UNSET
  # Rescue every library error through this shared family. code is the library's code, as a Symbol.
  module Error
    attr_reader :code, :http_status
    def initialize(message = nil, code:, http_status: nil)
      @code, @http_status = code.to_sym, http_status
      super(message)
    end
  end
  class LibraryError < StandardError
    include Error
  end
  private_constant :LibraryError
  # The caller's mistake; also an ArgumentError for normal Ruby argument handling.
  class UsageError < ArgumentError
    include Error
  end
  # A set-up problem: the key, the library or the local machine.
  class SetupError < LibraryError; end
  # The backend refused or failed the whole call.
  class BackendError < LibraryError; end
  # A cancelled call, including a Ruby interrupt while it waits.
  class CancelledError < LibraryError; end
  # A fault in ThinkThen.
  class InternalError < LibraryError; end

  # Rescue either missing-answer outcome without treating uncertainty as failure.
  module NoAnswerError; end

  # A probability band did not select a definite answer.
  class UnsureError < StandardError
    include NoAnswerError
    attr_reader :probability, :row
    def initialize(row)
      @row, @probability = row, row.probability
      super("the answer is not sure")
    end
  end
  # Records that failed: their results, in input order.
  class FailedError < LibraryError
    include NoAnswerError
    attr_reader :rows
    def initialize(message = nil, code:, http_status: nil, rows: [])
      @rows = rows.freeze
      super(message, code: code, http_status: http_status)
    end
  end

  def self.native
    raise @native_error if @native_error
    require_relative "thinkthen/native"
    private_constant :Native
    Native
  rescue SetupError => error
    @native_error = error
    raise
  end
  private_class_method :native

  # Cancel any attached calls without closing their client.
  class Cancel
    def initialize
      @mutex, @cancelled, @calls = Mutex.new, false, []
    end
    def cancel
      @mutex.synchronize do
        @cancelled = true
        @calls.each { |reference| reference.__getobj__.cancel if reference.weakref_alive? }
      end
      nil
    end
    def cancelled? = @mutex.synchronize { @cancelled }
    def attach(owner)
      @mutex.synchronize do
        @calls.reject! { |reference| !reference.weakref_alive? }
        @calls << WeakRef.new(owner)
        owner.cancel if @cancelled
      end
    end
    def detach(owner) = @mutex.synchronize { @calls.reject! { |reference| !reference.weakref_alive? || reference.__getobj__.equal?(owner) } }
  end
end
require_relative "thinkthen/values"
require_relative "thinkthen/questions"
require_relative "thinkthen/row"
require_relative "thinkthen/call_owner"
require_relative "thinkthen/rows"
require_relative "thinkthen/client"
require_relative "thinkthen/configuration"
