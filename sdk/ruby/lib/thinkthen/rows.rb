# frozen_string_literal: true

module ThinkThen
  # A single-pass Enumerable of a call's results. Close it when external iteration stops early.
  # Each read waits on the caller's thread; the layer starts no thread of its own, except to
  # free a call closed in a fiber with a scheduler (see CallOwner#close).
  class Rows < Enumerator
    # Records the caller already holds go in the request, so the library batches them
    # as a whole; records that arrive over time are sent one at a time as it asks.
    # A filter's failed rows are held for its one error instead of being yielded.
    def initialize(client, request, records, cancel, decode, hold: true, filter: false)
      @client, @decode, @items, @failed, @position, @settled, @filter = client, decode, {}, {}, 0, 0, filter
      initial = records.is_a?(Array) ? Array.new(records) : nil
      @initial = initial
      held = hold && initial ? Native.with_records(request, initial) : nil
      @position = initial.size if held && initial
      @owner = CallOwner.new(client.send(:admit, held || request))
      @cancel = cancel
      @cancel&.attach(@owner)
      # @type var input: untyped
      input = (initial || records.nil?) ? nil : records
      @records = input&.to_enum(:each)
      @driver = Mutex.new
      @traversal = Mutex.new
      @traversing = false
      # Steep crashes on super with this native Enumerator constructor block.
      # Only the core initializer crosses this boundary; produce stays checked.
      # @type var initializer: untyped
      initializer = Enumerator.instance_method(:initialize)
      initializer.bind_call(self, initial ? initial.size : records.respond_to?(:size) ? records.size : nil) { |yielder| produce(yielder) }
      # The block above captures this scope; drop the admitted copy it no longer needs.
      initial = nil
    rescue Exception
      close if @owner
      raise
    end

    def each
      return self unless block_given?
      entered = false
      begin
        @traversal.synchronize do
          raise ThreadError, "call already has an active driver" if @traversing
          @traversing = entered = true
        end
        super { |row| yield row }
      ensure
        if entered
          begin
            close
          ensure
            @traversal.synchronize { @traversing = false }
          end
        end
      end
    end

    def cancel
      @client.send(:check_process)
      @owner.cancel
    end
    def close
      @client.send(:check_process)
      @owner.close
      @cancel&.detach(@owner)
      release
      @client.send(:forget, self)
      nil
    end
    def closed? = @owner.closed?

    def rewind
      raise IOError, "calls cannot be rewound"
    end

    private

    def produce(yielder)
      begin
        while true
          row = begin
            pull
          rescue StopIteration
            break
          end
          yielder << row
        end
      ensure
        close
      end
    end

    def pull
      @client.send(:check_process)
      unless @driver.try_lock
        raise ThreadError, "call already has an active driver"
      end
      begin
        # Thread#kill is not an Exception, so only Object holds it back here.
        Thread.handle_interrupt(Object => :never) do
          begin
            drive
          rescue Interrupt
            @owner.cancel
            raise Native.layer_error("local.cancelled")
          end
        end
      ensure
        @driver.unlock
        release if @owner.closed?
      end
    end

    # A driver held in caller input must not hold up close, so it releases on its way out.
    def release
      return unless @driver&.try_lock
      begin
        @initial = nil
        @items.clear
        @failed.clear
        @records = nil
      ensure
        @driver.unlock
      end
    end

    def drive
      while true
        (kind, value, json), settled = @owner.use do |pointer|
          # An interrupt reaches Ruby between the library's short waits.
          step = Thread.handle_interrupt(Object => :immediate) { Native.step(pointer) }
          [step, Native.thinkthen_general_settled(pointer)]
        end
        # The row takes its own record first, since the settled count already includes it.
        record = kind == :result ? item(value["position"]) : nil
        settle(settled)
        case kind
        when :result
          if @filter && value["status"] == "failed"
            @failed[value["position"]] = record
            next
          end
          return @decode.call(value, record, json)
        when :end then raise StopIteration
        when :failure
          # @type var rows: Array[untyped]
          rows = Array(value["failed"])
          failed = rows.map { |row| @decode.call(row, @failed.delete(row["position"]), nil) }
          raise Native.exception(value, failed)
        end
        supply_input
      end
    end

    # The library needs no record at or below the settled count again, so drop each one held.
    def settle(settled)
      ((@settled + 1)..settled).each { |at| @items.delete(at) }
      @settled = settled if settled > @settled
    end

    def item(position)
      return nil unless position.is_a?(Integer)
      @initial ? @initial[position - 1] : @items.delete(position)
    end

    # A row that finishes while this waits for the caller's next record arrives with that record.
    def supply_input
      initial = @initial
      if initial
        return end_input if @position >= initial.size
        record = initial.fetch(@position)
      else
        records = @records
        return end_input unless records
        begin
          # Caller input may block in Ruby; native storage stays protected outside it.
          record = Thread.handle_interrupt(Object => :immediate) { records.next }
        rescue StopIteration
          return end_input
        end
      end
      @position += 1
      @items[@position] = record unless initial
      json = Native.record(record) || Native::NOT_JSON
      @owner.use { |pointer| Native.send_record(pointer, json) }
    end

    def end_input
      @owner.use { |pointer| Native.thinkthen_general_end_input(pointer) }
      nil
    end
  end
end
