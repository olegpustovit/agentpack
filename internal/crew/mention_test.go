package crew

import (
	"encoding/json"
	"os"
	"slices"
	"testing"
)

func TestMentionedMatchesSharedCases(t *testing.T) {
	data, err := os.ReadFile("../../testdata/mentions.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Text  string   `json:"text"`
		Names []string `json:"names"`
		Want  []string `json:"want"`
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	for _, c := range cases {
		got := []string{}
		for _, i := range Mentioned(c.Text, c.Names) {
			got = append(got, c.Names[i])
		}
		if !slices.Equal(got, c.Want) {
			t.Errorf("Mentioned(%q) = %q, want %q", c.Text, got, c.Want)
		}
	}
}
