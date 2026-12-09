# Library packages

The owner can save local skills, commands, and agents from a project's **In this repo** list. Saving creates a plugin in the Library. It keeps the files in the checkout, including any support files inside a skill directory. Select the full set of items when saving a new revision of an existing package.

The Library replicates immutable package revisions and their content between enrolled gateways. Type the package name in another project's package picker to install it. On the command line, use `ap add library/<id>` to follow a package or `ap add library/<id>@<commit>` to install one exact revision. An owner-authorized agent can list and save items with `list_project_artifacts` and `save_project_package`, then pass the returned exact spec to `install_package`.

Following installs keep the pin recorded in `pack.lock` until you run `ap update`, `ap lock --update`, or `ap sync --update-lock`. An exact dependency stays on its chosen revision. Removing a package from the Library hides it from new installs. The Library retains its content for existing exact pins and cache repair. A gateway must have received the revision before it can restore a missing cache entry.

**Move out** adds an exact Library dependency in a standalone checkout and stages Git deletions for the reviewed paths. The checkout needs clean, tracked source files and no competing artifact provider. A folded pack must belong to a single checkout. Review the manifest and lock changes together with the staged deletions when you commit. **Put back** restores those paths and removes the exact dependency. Before you commit the deletion, Put back restores the original Git index entries. After you commit it, the restored files are untracked for you to review. The Library keeps the copy in either case.

See [Lockfile](lockfile.md#library-pins) for the recorded pin and cache identity.

## Local skills on the project page

Each project page lists skills, commands and agents the checkout keeps under
`.claude/` and `.agents/` in **In this repo**. Identical copies across
`.claude` and `.agents` collapse into one row, items that link outside their
folder are marked **Blocked**, and items that match an installed package are
marked **Duplicate**.

Select rows, choose a lowercase package name, and click **Save to Library** (or
**Save to _name_** to save a new revision when a row reads **Changed**) to copy
them into the Library without editing the repository. Saved packages replicate
across your mesh and appear under **Add a package or MCP server** on any other
project page.

When a checkout supports extraction, **Move out of repo** removes the confirmed
files from the checkout and pins the Library package instead; **Put back** on
the moved package row restores the original files.
