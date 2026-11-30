# Remote File Manager

The bundled remote filesystem browser. CADRE hosts the React component directly and supplies
directory listings from the selected machine. The package has no daemon service or filesystem
bridge and does not accept arbitrary plugin frames as filesystem clients.

The component supports list and grid layouts, a path bar, filtering, sorting, keyboard
selection, and a read-only browse mode. CADRE wraps it for the session working-directory view and
the remote path picker. When the plugin is unavailable, the desktop falls back to its narrow native
picker for local file/directory selection. Remote selections fall back to CADRE's daemon-backed
tree because a native dialog cannot browse another machine.
