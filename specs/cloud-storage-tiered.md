# Cloud Storage (Tiered) — Phase 4+

Hot (0-90d, PostgreSQL+S3), Warm (90d-2y, compressed S3), Cold (2y+, Glacier).
Local `chronicle sync` pushes sessions to cloud. Pricing accounts for ~$21/team/month storage cost.
See /specs/session-storage.md for local storage that feeds this.
