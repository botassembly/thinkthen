# frozen_string_literal: true

require "fileutils"
require "rbconfig"
require "tmpdir"

# Use the shared ABI libraries through the gem's ordinary packaged loader.
def native_abi_cases
  manifest = JSON.parse(File.read(File.join(ENV.fetch("THINKTHEN_NATIVE_FIXTURES"), "manifest.json"), encoding: Encoding::UTF_8))
  installed = File.dirname($LOADED_FEATURES.find { |path| path.end_with?("/lib/thinkthen.rb") })
  rules = File.expand_path("../scripts/thin-layers/ruby.json", ENV.fetch("THINKTHEN_CASES"))
  bound = JSON.parse(File.read(rules)).fetch("native").keys
  manifest.fetch("cases").each do |test|
    # A library missing a function Ruby never names is not Ruby's to refuse.
    next puts("shared ABI #{test.fetch('name')}: Ruby does not name #{test['missing']}") if test["missing"] && !bound.include?(test["missing"])
    Dir.mktmpdir("ruby-abi-") do |temporary|
      FileUtils.cp_r(File.join(installed, "."), temporary)
      library = Dir[File.join(temporary, "thinkthen", "*thinkthen_ffi.*")].fetch(0)
      FileUtils.cp(test.fetch("library"), library)
      source = <<~'RUBY'
        begin
          require "thinkthen"
          abort "require eagerly loaded the engine" if ThinkThen.const_defined?(:Native, false)
          ThinkThen::Client.open(backend: :stub) do |client|
            row = client.decide_each("Ready?", [ARGV.fetch(0) == "unknown-error" ? nil : "record"]).first
            abort "wrong row" unless row.function == :decide && row.position == 1 && row.source.backend == :stub
          end
          puts "accepted"
        rescue ThinkThen::Error => error
          abort "wrong compatibility code" unless error.code == :"usage.abi"
          abort "wrong compatibility class: #{error.class}" unless error.is_a?(ThinkThen::SetupError)
          again = begin
            ThinkThen::Client.open(backend: :stub) {}
          rescue ThinkThen::Error => repeated
            repeated
          end
          abort "a second open loaded the refused engine again" unless again.equal?(error)
          puts "rejected"
        end
      RUBY
      output, status = Open3.capture2e(RbConfig.ruby, "-I", temporary, "-e", source, test.fetch("name"))
      assert(status.success?, "ABI child #{test.fetch('name')}: #{output}")
      equal(test.fetch("accept") ? "accepted" : "rejected", output.strip, "shared ABI #{test.fetch('name')}")
    end
  end
  puts "installed Ruby gem: shared ABI acceptance and refusal cases pass"
end
