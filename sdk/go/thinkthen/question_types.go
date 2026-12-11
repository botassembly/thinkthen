//go:build cgo

package thinkthen

// DecideQuestion describes a decide call.
type DecideQuestion struct {
	Question  string
	Field     string
	Name      string
	YesMeans  string
	NoMeans   string
	Threshold Threshold
}

func (v DecideQuestion) question()           {}
func (v DecideQuestion) annotationQuestion() {}
func (v DecideQuestion) definition() question {
	q := newQuestion(FunctionDecide, v.Field, v.Name, v.Threshold)
	q.fields["question"] = v.Question
	return q.set("yes_means", v.YesMeans).set("no_means", v.NoMeans)
}

// ChooseQuestion describes a choose call.
type ChooseQuestion[C ~string] struct {
	Question     string
	Field        string
	Name         string
	Threshold    Cut
	Choices      []C
	Descriptions map[C]string
}

func (v ChooseQuestion[C]) question()           {}
func (v ChooseQuestion[C]) annotationQuestion() {}
func (v ChooseQuestion[C]) definition() question {
	q := newQuestion(FunctionChoose, v.Field, v.Name, v.Threshold)
	q.fields["question"] = v.Question
	return q.options("choices", names(v.Choices), describedNames(v.Descriptions))
}

// TagQuestion describes a tag call.
type TagQuestion[C ~string] struct {
	Question     string
	Field        string
	Name         string
	Threshold    Cut
	Labels       []C
	Descriptions map[C]string
}

func (v TagQuestion[C]) question()           {}
func (v TagQuestion[C]) annotationQuestion() {}
func (v TagQuestion[C]) definition() question {
	q := newQuestion(FunctionTag, v.Field, v.Name, v.Threshold)
	q.fields["question"] = v.Question
	return q.options("labels", names(v.Labels), describedNames(v.Descriptions))
}

// ScoreQuestion describes a score call.
type ScoreQuestion[C ~string] struct {
	Question     string
	Field        string
	Name         string
	Levels       []C
	Descriptions map[C]string
}

func (v ScoreQuestion[C]) question()           {}
func (v ScoreQuestion[C]) annotationQuestion() {}
func (v ScoreQuestion[C]) definition() question {
	q := newQuestion(FunctionScore, v.Field, v.Name, nil)
	q.fields["question"] = v.Question
	return q.options("levels", names(v.Levels), describedNames(v.Descriptions))
}

// FilterQuestion describes a filter call.
type FilterQuestion struct {
	Question  string
	Field     string
	Name      string
	YesMeans  string
	NoMeans   string
	Threshold Cut
}

func (v FilterQuestion) question() {}
func (v FilterQuestion) definition() question {
	q := newQuestion(FunctionFilter, v.Field, v.Name, v.Threshold)
	q.fields["question"] = v.Question
	return q.set("yes_means", v.YesMeans).set("no_means", v.NoMeans)
}

// RankQuestion describes a rank call.
type RankQuestion[C ~string] struct {
	Question     string
	Field        string
	Name         string
	Levels       []C
	Descriptions map[C]string
	Top          int
}

func (v RankQuestion[C]) question() {}
func (v RankQuestion[C]) definition() question {
	q := newQuestion(FunctionRank, v.Field, v.Name, nil)
	q.fields["question"] = v.Question
	if v.Top != 0 {
		q.fields["top"] = v.Top
	}
	return q.options("levels", names(v.Levels), describedNames(v.Descriptions))
}

// FindQuestion describes a find call.
type FindQuestion struct {
	Question  string
	Field     string
	Name      string
	Threshold Cut
}

func (v FindQuestion) question()           {}
func (v FindQuestion) annotationQuestion() {}
func (v FindQuestion) definition() question {
	q := newQuestion(FunctionFind, v.Field, v.Name, v.Threshold)
	q.fields["question"] = v.Question
	return q
}

// RecognizeQuestion describes a recognize call.
type RecognizeQuestion struct {
	Threshold Cut
	Field     string
	Name      string
	Kinds     []string
}

func (v RecognizeQuestion) question()           {}
func (v RecognizeQuestion) annotationQuestion() {}
func (v RecognizeQuestion) definition() question {
	q := newQuestion(FunctionRecognize, v.Field, v.Name, v.Threshold)
	q.fields["kinds"] = names(v.Kinds)
	return q
}

// RelateQuestion describes a relate call.
type RelateQuestion struct {
	Threshold Cut
	Field     string
	Name      string
	Rules     []RelationRule
}

func (v RelateQuestion) question()           {}
func (v RelateQuestion) annotationQuestion() {}
func (v RelateQuestion) definition() question {
	q := newQuestion(FunctionRelate, v.Field, v.Name, v.Threshold)
	q.fields["rules"] = append([]RelationRule{}, v.Rules...)
	return q
}

// AnnotateQuestion describes an annotate call.
type AnnotateQuestion struct {
	Field     string
	Name      string
	Questions map[string]AnnotationQuestion
}

func (v AnnotateQuestion) definition() question {
	q := newQuestion(FunctionAnnotate, v.Field, v.Name, nil)
	children := make(map[string]question, len(v.Questions))
	for name, child := range v.Questions {
		children[name] = snapshot(child)
	}
	q.fields["questions"] = children
	return q
}
