package registry

import (
	"encoding/json"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
)

func TestSavedTreeReplicatesWithoutEnteringIndex(t *testing.T) {
	a, b := newStore(t), newStore(t)
	files := []cache.TreeFile{
		{Path: ".claude-plugin/plugin.json", Data: []byte("{\"name\":\"portable\"}")},
		{Path: "skills/portable/SKILL.md", Data: make([]byte, cache.PortableTreeMaxBytes-100), Executable: true},
	}
	tree := savedTree{ObjectType: savedTreeType, Schema: objectSchema, ContentHash: cache.TreeFilesDigest(files), Files: files}
	id, err := a.writeObject(tree)
	if err != nil {
		t.Fatal(err)
	}
	copyRegistry(t, a, b)
	if packs, err := b.ListAgentpacks(); err != nil || len(packs) != 0 {
		t.Fatalf("index: %v, %v", packs, err)
	}
	var restored savedTree
	if err := b.readObject(id, &restored); err != nil || !validSavedTree(restored) {
		t.Fatalf("read tree: %v", err)
	}
	tree.Files[1].Path = "skills/../outside"
	data, err := json.Marshal(tree)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := decodeImported(data); err == nil {
		t.Fatal("accepted an escaping payload path")
	}
}
