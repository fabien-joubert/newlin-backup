# Newlin documentation

Start with the [introduction](guide/introduction.md), [features](guide/features.md) and [how it works](guide/how-it-works.md). To try a round trip, [back up a folder](guide/backup.md) and [restore it elsewhere](guide/restore.md).

## Source map

- [Guide](guide/) contains the introductory chapters and [FAQ](guide/faq.md). [Won’t do](reference/WONTDO.md) explains the project’s boundaries.
- [Reference](reference/) covers the [V5 format](reference/FORMAT.md), [reader](reference/READER.md), [guarantees](reference/GUARANTEES.md) and [proofs](reference/PROOFS.md).
- [Figures](figures/) contains standalone SVG diagrams. Each needs a title, description, Markdown alt text and caption.
- [Evidence](evidence/) preserves verification records. Keep historical outputs unchanged.
- [Styles](style.css) and [dependency notes](dependencies.json) feed the [manual builder](../scripts/manual/build.py). See the [build instructions](../README.md#offline-v5-manual).

## Notices

Start a Markdown quote with a marker on its own line. Keep the next line inside the quote.

```markdown
> [!WARNING]
> Keep the restore folder private.
```

Use `NOTE` for context, `INFO` for an optional action, `WARNING` for a risk, `ERROR` for recovery after a failure and `CRITICAL` for a risk of irreversible loss.
