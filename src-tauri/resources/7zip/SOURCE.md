# Bundled 7-Zip

- Version: 7-Zip 26.06 (x64), Igor Pavlov
- Source: official release https://github.com/ip7z/7zip/releases/tag/26.06 (linked from 7-zip.org)
- File: 7z2606-x64.msi, SHA256 6dc822569e777d9a3ecd5ffcbc22b55600af87e6c5d9810a64e8566cf5a4af9f (equal to the GitHub digest)
- Extracted with `msiexec /a` (administrative extraction, no installation); only 7z.exe, 7z.dll and License.txt were taken.
- Licence: GNU LGPL + unRAR restriction, see License.txt.
- Used privately by the launcher from its own folder: no registration, no file associations, does not touch an installed 7-Zip or WinRAR.
