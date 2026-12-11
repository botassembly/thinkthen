# frozen_string_literal: true

module ThinkThen
  # An immutable question, as the library admitted it.
  class Question
    attr_reader :value
    def symbols? = !!@symbols
    # Send what the caller gave; the library refuses what it cannot admit.
    def initialize(function, text = nil, **options)
      ThinkThen.send(:native)
      definition = {"function" => function.to_s}
      definition["question"] = text unless text.nil?
      options.each { |name, option| definition[name.to_s] = option unless option.nil? }
      threshold = definition["threshold"]
      # JSON cannot carry an infinite or NaN bar, so the library words that refusal by its site.
      if (threshold.is_a?(Hash) ? threshold.values : [threshold]).any? { |bar| bar.is_a?(Float) && !bar.finite? }
        raise Native.layer_error("usage.threshold", site: "nonfinite_threshold")
      end
      @value = Values.freeze_copy(Native.report({"operation" => "question", "question" => definition}, code: "usage.question"))
      freeze
    end
    # A path of keys and indexes as a JSON pointer.
    def self.field(value)
      return value unless value.is_a?(Array)
      value.map do |part|
        case part
        when String, Symbol then "/" + part.to_s.gsub("~", "~0").gsub("/", "~1")
        when Integer
          raise ThinkThen.send(:native).layer_error("usage.argument") if part.negative?
          "/#{part}"
        else raise ThinkThen.send(:native).layer_error("usage.argument")
        end
      end.join
    end
    # A Range is a low/high band; an open or exclusive Range has no band to send.
    def self.threshold(value)
      return value unless value.is_a?(Range)
      raise ThinkThen.send(:native).layer_error("usage.argument") if value.exclude_end? || value.begin.nil? || value.end.nil?
      {"low" => value.begin, "high" => value.end}
    end
    # Answer names as strings, with each description beside its name.
    def self.list(field, values, descriptions = nil)
      # A Symbol domain answers with Symbols, so a domain may not mix Symbols with other names.
      if values.is_a?(Array) && values.any? { |value| value.is_a?(Symbol) } && !values.all? { |value| value.is_a?(Symbol) }
        raise ThinkThen.send(:native).layer_error("usage.argument")
      end
      descriptions = descriptions.transform_keys(&:to_s) if descriptions.is_a?(Hash)
      options = values.is_a?(Array) ? values.map do |value|
        name = value.is_a?(Symbol) ? value.to_s : value
        description = descriptions.is_a?(Hash) ? descriptions.delete(name) : nil
        description.nil? ? name : {"name" => name, "description" => description}
      end : values
      # @type var result: Hash[Symbol, untyped]
      result = {field => options}
      # Descriptions that name no answer go to the library, which refuses them.
      result[:descriptions] = descriptions unless descriptions.nil? || descriptions.respond_to?(:empty?) && descriptions.empty?
      result
    end
  end
  # A yes-or-no question with an optional cut or uncertainty band.
  class DecideQuestion < Question
    def initialize(text, threshold: nil, field: nil, yes_means: nil, no_means: nil)
      super(:decide, text, **{yes_means: yes_means, no_means: no_means, threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question selecting one named choice.
  class ChooseQuestion < Question
    def initialize(text, choices:, threshold: nil, field: nil, descriptions: nil)
      @symbols = choices.is_a?(Array) && choices.all? { |entry| entry.is_a?(Symbol) }
      super(:choose, text, **{**Question.list(:choices, choices, descriptions), threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question selecting every label above the threshold.
  class TagQuestion < Question
    def initialize(text, labels:, threshold: nil, field: nil, descriptions: nil)
      @symbols = labels.is_a?(Array) && labels.all? { |entry| entry.is_a?(Symbol) }
      super(:tag, text, **{**Question.list(:labels, labels, descriptions), threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question scoring text on ordered levels.
  class ScoreQuestion < Question
    def initialize(text, levels:, field: nil, descriptions: nil)
      super(:score, text, **{**Question.list(:levels, levels, descriptions), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question deciding which input records to keep.
  class FilterQuestion < Question
    def initialize(text, threshold: nil, field: nil, yes_means: nil, no_means: nil)
      super(:filter, text, **{yes_means: yes_means, no_means: no_means, threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question ordering records against levels, with an optional top count.
  class RankQuestion < Question
    def initialize(text, levels:, top: nil, field: nil, descriptions: nil)
      super(:rank, text, **{**Question.list(:levels, levels, descriptions), top: top, field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A question finding a text span.
  class FindQuestion < Question
    def initialize(text, threshold: nil, field: nil)
      super(:find, text, **{threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # A set of kinds to recognize in text.
  class RecognizeQuestion < Question
    def initialize(kinds:, threshold: nil, field: nil)
      super(:recognize, nil, **{**Question.list(:kinds, kinds), threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # Relationship rules to evaluate between recognized names.
  class RelateQuestion < Question
    def initialize(rules:, threshold: nil, field: nil)
      rules = rules.map { |rule| rule.is_a?(RelationRule) ? rule.send(:definition) : rule } if rules.is_a?(Array)
      super(:relate, nil, **{rules: rules, threshold: Question.threshold(threshold), field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
  # An immutable collection of saved, named questions.
  class Toolbox
    # The immutable named question definitions.
    attr_reader :questions
    def initialize(questions:)
      raise ThinkThen.send(:native).layer_error("usage.argument") unless questions.is_a?(Hash)
      @questions = questions.to_h do |name, question|
        raise ThinkThen.send(:native).layer_error("usage.argument") unless (name.is_a?(String) || name.is_a?(Symbol)) && question.is_a?(Question)
        [name.to_s.freeze, question]
      end.freeze
      freeze
    end
    %i[decide choose tag score filter rank find recognize relate].each do |function|
      # The library refuses a missing name or another function, in the words every language gives.
      define_method(function) do |name|
        ThinkThen.send(:native)
        selected = Native.report({"operation" => "toolbox", "questions" => @questions.transform_values(&:value), "save" => false,
                                  "select" => {"name" => name.to_s, "function" => function.to_s}}, code: "usage.question")
        @questions.fetch(selected.fetch("questions").keys.first)
      end
    end
    # Read a saved toolbox from a UTF-8 JSON file.
    def self.load_file(path) = from_json(File.read(path))
    # Read the saved toolbox JSON format.
    def self.from_json(json)
      ThinkThen.send(:native)
      saved = Native.report({"operation" => "toolbox", "saved" => json})
      questions = saved.fetch("questions").transform_values do |value|
        klass = ThinkThen.const_get("#{value.fetch("function").capitalize}Question")
        question = klass.allocate
        question.instance_variable_set(:@value, Values.freeze_copy(value))
        question.freeze
      end
      self == AnnotationQuestions ? AnnotationQuestions.new(**questions.transform_keys(&:to_sym)) : new(questions: questions)
    end
    def to_json(*_args)
      ThinkThen.send(:native)
      Native.report({"operation" => "toolbox", "questions" => @questions.transform_values(&:value)}, code: "usage.question").fetch("saved")
    end
  end
  # Named questions evaluated together for one record.
  class AnnotationQuestions < Toolbox
    attr_reader :questions
    def initialize(**questions)
      super(questions: questions)
      ThinkThen.send(:native)
      Native.report({"operation" => "question", "question" => {"function" => "annotate", "questions" => value}}, code: "usage.question")
    end
    def value = @questions.transform_values(&:value)
  end
  # A reusable annotation form with optional field selection.
  class AnnotateQuestion < Question
    attr_reader :questions
    def initialize(questions, field: nil)
      questions = AnnotationQuestions.new(**questions.transform_keys(&:to_sym)) if questions.is_a?(Hash)
      if questions.is_a?(Toolbox) && !questions.is_a?(AnnotationQuestions)
        # A Toolbox may hold rank questions; AnnotationQuestions refuses them when it is built.
        # @type var held: untyped
        held = questions.questions
        questions = AnnotationQuestions.new(**held)
      end
      raise ThinkThen.send(:native).layer_error("usage.argument") unless questions.is_a?(AnnotationQuestions)
      @questions = questions.questions
      super(:annotate, nil, questions: questions.value, **{field: Question.field(field)}.reject { |_, value| value.nil? })
    end
  end
end
