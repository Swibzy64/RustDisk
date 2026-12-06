# Security Policy

## Reporting a Vulnerability

If you discover a security issue in RustDisk, please open a private security advisory on GitHub or report it directly to the repository maintainer rather than posting exploit details in a public issue.

## Safety Design

- RustDisk uses standard read-only Windows filesystem APIs to scan drives and does not require administrator privileges.
- Deletions move files and folders to the Windows **Recycle Bin** rather than permanently erasing them.
