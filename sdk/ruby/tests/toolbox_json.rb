# frozen_string_literal: true

# Feature: saved entries restore typed Ruby questions and preserve execution.
def ruby_toolbox_json
  root = File.join(ENV.fetch("THINKTHEN_CASES"), "toolbox")
  json = File.read(File.join(root, "questions.json"))
  box = ThinkThen::Toolbox.from_json(json)
  assert(box.filter(:ready).is_a?(ThinkThen::FilterQuestion), "loaded filter is typed")
  assert(box.choose(:topic).is_a?(ThinkThen::ChooseQuestion), "loaded choice is typed")
  assert(box.relate(:names).is_a?(ThinkThen::RelateQuestion), "loaded relation is typed")
  equal(JSON.parse(json), JSON.parse(box.to_json), "saved options survive")
  again = ThinkThen::Toolbox.from_json(box.to_json)
  ThinkThen::Client.open(backend: :stub) do |client|
    inline = ThinkThen::ChooseQuestion.new("Which topic?", choices: %w[billing shipping], threshold: 0.7, field: "/body")
    equal(client.choose(inline, {"body" => "billing inquiry"}).to_h,
          client.choose(again.choose(:topic), {"body" => "billing inquiry"}).to_h, "loaded choice keeps execution")
    record = {"body" => "Ada pays Acme."}
    equal(client.recognize(record, kinds: %w[person company], threshold: 0.6, field: "/body").to_h,
          client.recognize(again.recognize(:recognized), record).to_h, "loaded recognition runs")
    rule = ThinkThen::RelationRule.new(relation: "pays", source: "person", target: "company", reads: "pays money to", either: true)
    equal(client.relate_each([record], rules: [rule], threshold: 0.7).map(&:to_h),
          client.relate_each(again.relate(:names), [record]).map(&:to_h), "loaded relation runs")
    constructed = ThinkThen::Toolbox.new(questions: {"choice" => inline})
    equal(inline.value, ThinkThen::Toolbox.from_json(constructed.to_json).choose(:choice).value, "constructed toolbox saves")
  end
  JSON.parse(File.read(File.join(root, "malformed.json"))).each do |bad|
    error = raises(ThinkThen::UsageError) { ThinkThen::Toolbox.from_json(bad) }
    equal(:"usage.question", error.code, "shared malformed admission")
  end
end
