{{- /* The Markdown copy lists the questions in order, each with what its decision does. */ -}}
{{- $id := .Get 0 -}}
{{- $harness := index (where hugo.Data.harnesses.harnesses "id" $id) 0 -}}
{{- range hugo.Data.harnesses.questions }}
1. {{ .question }} Yes: `{{ .decision }}`. {{ index $harness.outcomes .decision }}
{{- end }}
1. Otherwise: `let_harness_decide`. {{ $harness.outcomes.let_harness_decide }}
