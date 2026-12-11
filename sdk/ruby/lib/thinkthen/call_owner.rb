# frozen_string_literal: true

module ThinkThen
  # The owner pins a call across every foreign call. Only cancel may enter
  # alongside a driver; close cancels, waits for the driver to leave, then frees.
  class CallOwner
    def initialize(pointer)
      @pid = Process.pid
      @pointer = Native::CallPointer.new(pointer)
      @mutex = Mutex.new
      @idle = ConditionVariable.new
      @active = false
      @closing = false
    end

    def use
      check_process
      pointer = @mutex.synchronize do
        raise Native.layer_error("usage.closed") if @closing || !@pointer
        raise ThreadError, "call already has an active driver" if @active
        @active = true
        @pointer
      end
      begin
        yield pointer
      ensure
        @mutex.synchronize do
          @active = false
          @idle.broadcast
        end
      end
    end

    def cancel
      check_process
      @mutex.synchronize { Native.thinkthen_general_cancel(@pointer) if @pointer }
      nil
    end

    # Freeing returns at once, so a fiber with a scheduler frees on its own thread.
    def close
      check_process
      Thread.handle_interrupt(Object => :never) do
        pointer = @mutex.synchronize do
          next nil unless @pointer
          @closing = true
          Native.thinkthen_general_cancel(@pointer)
          @idle.wait(@mutex) while @active
          taken, @pointer = @pointer, nil
          taken
        end
        pointer&.free
      end
      nil
    end

    def closed?
      @mutex.synchronize { !@pointer }
    end

    private

    def check_process
      raise IOError, "call belongs to another process; create a client after fork" unless @pid == Process.pid
    end
  end
  private_constant :CallOwner
end
