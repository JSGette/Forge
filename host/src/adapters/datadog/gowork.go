// Read the workspace with the exact x/mod parser vendored in the selected
// Gazelle distribution. The program never invokes Go or edits the workspace.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/bazel-contrib/bazel-gazelle/v2/label"
	"golang.org/x/mod/modfile"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type repository struct {
	Import, Path, Version, Sum string
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func read(path string) []byte {
	data, err := os.ReadFile(path)
	check(err)
	return data
}

func main() {
	work := os.Args[1]
	workspace, err := modfile.ParseWork(work, read(work), nil)
	check(err)
	local := map[string]string{}
	versions := map[string]string{}
	replacements := map[module.Version]module.Version{}
	sums := map[module.Version]string{}
	readSums := func(path string) {
		f, err := os.Open(path)
		if os.IsNotExist(err) {
			return
		}
		check(err)
		defer f.Close()
		input := bufio.NewScanner(f)
		for input.Scan() {
			words := strings.Fields(input.Text())
			if len(words) != 3 || strings.HasSuffix(words[1], "/go.mod") {
				continue
			}
			k := module.Version{Path: words[0], Version: words[1]}
			if previous, ok := sums[k]; ok && previous != words[2] {
				panic("conflicting checksums: " + k.String())
			}
			sums[k] = words[2]
		}
		check(input.Err())
	}
	readSums(work + ".sum")
	for _, use := range workspace.Use {
		dir := filepath.Join(filepath.Dir(work), use.Path)
		path := filepath.Join(dir, "go.mod")
		m, err := modfile.Parse(path, read(path), nil)
		check(err)
		local[m.Module.Mod.Path] = use.Path
		readSums(filepath.Join(dir, "go.sum"))
		for _, r := range m.Require {
			if semver.Compare(r.Mod.Version, versions[r.Mod.Path]) > 0 {
				versions[r.Mod.Path] = r.Mod.Version
			}
		}
		for _, r := range m.Replace {
			if prev, ok := replacements[r.Old]; ok && prev != r.New && r.New.Version != "" {
				panic(fmt.Sprintf("inconsistent replacement of %s: %s vs %s", r.Old, prev, r.New))
			}
			replacements[r.Old] = r.New
		}
	}
	for _, r := range workspace.Replace {
		replacements[r.Old] = r.New
	}
	repos := map[string]repository{}
	for path, version := range versions {
		if _, ok := local[path]; ok {
			continue
		}
		key := module.Version{Path: path, Version: version}
		if r, ok := replacements[key]; ok {
			key = r
		} else if r, ok := replacements[module.Version{Path: path}]; ok {
			key = r
		}
		name := label.ImportPathToBazelRepoName(path)
		if v, ok := repos[name]; ok {
			panic("ambiguous repository name: " + v.Import + " vs " + path)
		}
		repos[name] = repository{path, key.Path, key.Version, sums[key]}
	}
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"local": local, "external": repos}))
}
