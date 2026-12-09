# Library packages

The owner can save local skills, commands, and agents from a project's **In this repo** list. Saving creates a plugin in the Library. It keeps the files in the checkout, including any support files inside a skill directory. Select the full set of items when saving a new revision of an existing package.

The Library replicates immutable package revisions and their content between enrolled gateways. Type the package name in another project's package picker to install it. On the command line, use `ap add library/<id>` to follow a package or `ap add library/<id>@<commit>` to install one exact revision. An owner-authorized agent can list and save items with `list_project_artifacts` and `save_project_package`, then pass the returned exact spec to `install_package`.

Following installs keep the pin recorded in `pack.lock` until you run `ap update`, `ap lock --update`, or `ap sync --update-lock`. An exact dependency stays on its chosen revision. Removing a package from the Library hides it from new installs. The Library retains its content for existing exact pins and cache repair. A gateway must have received the revision before it can restore a missing cache entry.

**Move out** adds an exact Library dependency in a standalone checkout and stages Git deletions for the reviewed paths. The checkout needs clean, tracked source files and no competing artifact provider. A folded pack must belong to a single checkout. Review the manifest and lock changes together with the staged deletions when you commit. **Put back** restores those paths and removes the exact dependency. Before you commit the deletion, Put back restores the original Git index entries. After you commit it, the restored files are untracked for you to review. The Library keeps the copy in either case.

See [Lockfile](lockfile.md#library-pins) for the recorded pin and cache identity.
