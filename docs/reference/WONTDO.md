# Won’t do

**Small by design. Reliable by necessity.**

Newlin is a Rust library with a narrow purpose. Save data, check what survived and restore it on another machine. Keeping that core small makes it easier to audit the code, test failure cases and maintain a compatible reader over time.

Consider a nightly backup. Your application decides when to start and who to notify. Newlin writes the snapshot and reports the result. Years later, you can [restore the files](../guide/restore.md) with a compatible reader, the intact repository and the original key, even if that application is gone.

## What stays outside this repository

These are deliberate design choices. Applications built on Newlin can provide any of these features in separate repositories.

- **Command-line, terminal and graphical interfaces.** A script needs exit codes. A desktop app may need a file picker. Keeping those choices in the application lets both use the same backup logic.
- **Web servers and dashboards.** A network service needs authentication, security updates and an operator. A local restore should work without running a server.
- **Scheduling.** The application knows when a database export is complete or an external drive is connected. It can start the backup when the source is ready.
- **Background services.** The host controls startup, shutdown and retries. Calling the library should never require installing a permanent agent.
- **Notifications and monitoring.** Newlin returns results and errors. The application decides which events deserve an alert, who receives it and which details are safe to share.
- **Two-way synchronization.** A sync tool may propagate a deletion to every device. A backup should let you go back to the snapshot taken before that deletion. Resolving competing edits belongs in a sync tool.
- **User accounts.** Newlin can grant a reader access to selected data. The application verifies who owns that key and manages sign-in and account changes.
- **Data hosting.** You choose and control the [disk or S3 storage](../guide/backends.md). Recovering your data should never depend on a hosting service operated by Newlin.

## How to judge a proposed feature

Does it help a reader reconstruct saved data or help a writer produce a backup that can be checked? If it mainly changes how people run, present or operate those capabilities, it belongs in the application.

See [Features](../guide/features.md) for what Newlin does today and [Guarantees](../guide/guarantees.md) for the conditions recovery depends on.
