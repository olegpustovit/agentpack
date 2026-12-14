package resolve

import (
	"fmt"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/manifest"
)

type staticTagLister []Tag

func (tags staticTagLister) ListTags(string, string, bool) ([]Tag, error) { return tags, nil }

func TestConstraintsFromRefClassifiesCommitSemverAndTag(t *testing.T) {
	t.Parallel()
	commit := strings.Repeat("A", 40)
	constraints, err := ConstraintsFromRef(commit, true)
	if err != nil || constraints.Exact != strings.ToLower(commit) {
		t.Fatalf("commit = %+v, %v", constraints, err)
	}
	constraints, err = ConstraintsFromRef("^1.2", true)
	if err != nil || len(constraints.Semver) != 1 {
		t.Fatalf("semver = %+v, %v", constraints, err)
	}
	constraints, err = ConstraintsFromRef("v1.2.3", true)
	if err != nil || constraints.Tag != "v1.2.3" {
		t.Fatalf("tag = %+v, %v", constraints, err)
	}
}

func TestBareVersionUsesCaretSemantics(t *testing.T) {
	t.Parallel()
	constraints, err := ConstraintsFromRef("1.2.3", true)
	if err != nil {
		t.Fatal(err)
	}
	got, err := constraints.PickGitRef(staticTagLister{{Name: "v2.0.0"}, {Name: "v1.9.0"}, {Name: "v1.2.3"}}, "o", "r", false)
	if err != nil || got != "v1.9.0" {
		t.Fatalf("PickGitRef() = %q, %v", got, err)
	}
}

func TestMergedSemverRequirementsAllApply(t *testing.T) {
	t.Parallel()
	left, _ := ConstraintsFromRef(">=1.2.0", true)
	right, _ := ConstraintsFromRef("<2.0.0", true)
	if err := left.Merge(right); err != nil {
		t.Fatal(err)
	}
	got, err := left.PickGitRef(staticTagLister{{Name: "v2.1.0"}, {Name: "v1.8.0"}, {Name: "v1.1.0"}}, "o", "r", false)
	if err != nil || got != "v1.8.0" {
		t.Fatalf("PickGitRef() = %q, %v", got, err)
	}
}

func TestPickGitRefSemanticPrecedenceAndTies(t *testing.T) {
	for _, tc := range []struct {
		name, requirement, want string
		tags                    staticTagLister
	}{
		{"release before prerelease", ">=2.0.0-0 <3.0.0", "v2.0.0", staticTagLister{{Name: "2.0.0-rc.3"}, {Name: "v2.0.0"}, {Name: "v2.0.1.1"}}},
		{"numeric prerelease", ">=2.0.0-0 <2.0.0-zz", "2.0.0-rc.10", staticTagLister{{Name: "v2.0.0-rc.2"}, {Name: "2.0.0-rc.10"}, {Name: "v2.0.0"}}},
		{"overflow is lexical", ">=2.0.0-0 <2.0.0-zz", "v2.0.0-18446744073709551616", staticTagLister{{Name: "v2.0.0-18446744073709551615"}, {Name: "v2.0.0-18446744073709551616"}}},
		{"metadata tie", "^2.0.0", "v2.1.0+build-b", staticTagLister{{Name: "v2.0.0"}, {Name: "v2.1.0+build-b"}, {Name: "2.1.0+build-a"}}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			constraints, err := ConstraintsFromRef(tc.requirement, true)
			if err != nil {
				t.Fatal(err)
			}
			got, err := constraints.PickGitRef(tc.tags, "o", "r", false)
			if err != nil || got != tc.want {
				t.Fatalf("PickGitRef = %q, %v; want %q", got, err, tc.want)
			}
		})
	}
}

func BenchmarkPickGitRef(b *testing.B) {
	constraints, err := ConstraintsFromRef("^1.0.0", true)
	if err != nil {
		b.Fatal(err)
	}
	for _, order := range []string{"descending", "mixed"} {
		b.Run(order, func(b *testing.B) {
			const size = 1000
			tags := make(staticTagLister, size)
			for i := range tags {
				version := size - i
				if order == "mixed" {
					version = (i*349)%size + 1
				}
				tags[i] = Tag{Name: fmt.Sprintf("v1.%d.0", version)}
			}
			b.ResetTimer()
			for range b.N {
				got, err := constraints.PickGitRef(tags, "o", "r", false)
				if got != "v1.1000.0" || err != nil {
					b.Fatalf("PickGitRef = %q, %v", got, err)
				}
			}
		})
	}
}

func TestMergeRejectsConflictingPins(t *testing.T) {
	t.Parallel()
	left := ModuleConstraints{Branch: "main"}
	if err := left.Merge(ModuleConstraints{Branch: "dev"}); err == nil || !strings.Contains(err.Error(), "conflicting branches") {
		t.Fatalf("Merge() error = %v", err)
	}
}

func TestDependencyTableAllowsOnePin(t *testing.T) {
	t.Parallel()
	commit, tag := "abc", "v1"
	_, err := ConstraintsFromTable(manifest.DependencyTable{Commit: &commit, Tag: &tag}, "", false)
	if err == nil {
		t.Fatal("ConstraintsFromTable() accepted multiple pins")
	}
	path := "../local"
	_, err = ConstraintsFromTable(manifest.DependencyTable{Path: &path}, "", false)
	if err == nil {
		t.Fatal("ConstraintsFromTable() accepted path dependency")
	}
}
