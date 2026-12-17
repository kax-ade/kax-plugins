# Cadre Blender snapshots (archive only)

These are two independent staged resolutions of unfinished legacy merges.
Each patch is relative to the same historical main commit. Apply one per
fresh worktree. From the root of the archive branch:

The base is an ancestor of this branch. Use a full clone or run
`git fetch --unshallow origin` in a shallow clone.

```sh
git worktree add --detach ../authoring 7225dad98a172757dc2b65a481e327d877473aa0 &&
git -C ../authoring apply --index "$PWD/recovery/authoring.patch" &&
git -C ../authoring write-tree
git worktree add --detach ../discovery 7225dad98a172757dc2b65a481e327d877473aa0 &&
git -C ../discovery apply --index "$PWD/recovery/discovery.patch" &&
git -C ../discovery write-tree
```

Expected trees:

- Authoring: `76bde5b78f5bd1172f3d26ae76d5493332abc3a6`
- Discovery: `3496cdf757cb08ae0f07349011fa6e18320e08e0`

These restore the staged source trees, not Git's in-progress merge metadata.
