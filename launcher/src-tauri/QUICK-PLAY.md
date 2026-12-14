# Quick play and shared installations

The desktop shortcut runs this installation's launcher with `--play`. It uses the saved configuration and the same preflight and runner as Play. A second request goes to the current user's launcher. If that launcher belongs to a different installation, close it before using the shortcut.

Play, shader preparation and driver profile operations hold an exclusive lock in the runtime folder and, if separate, the launcher folder. Runtime installation locks the runtime folder. Update replacement holds both locks through restart or rollback. Another user can open the launcher but must wait until the operation finishes before using these files.

Each folder uses a persistent `.vodka-install.lock` file. The operating system releases ownership when the handle closes, including after a crash. Leave the file in place. Removing a lock file while another session uses it can defeat coordination.

For a read-only installation, the administrator should create an empty, readable `.vodka-install.lock` in each required folder before making it read-only. The launcher only needs read access to an existing lock. If it cannot create, open or exclusively lock the file, it refuses the operation. Updates and other writes still need permission to change their destination files.
