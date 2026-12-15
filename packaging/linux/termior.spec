Name:           termior
Version:        %{termior_version}
Release:        1
Summary:        Terminal-first development environment with an integrated AI assistant
License:        MIT
URL:            https://github.com/willmove/termior

%description
Termior brings a native terminal, editor, Git, file browser, and change review
into a single desktop workspace.

# Use the same stripped executable as the glibc 2.31 DEB and tarball. Keep
# automatic ELF dependency generation, but never re-strip the payload.
%global __os_install_post %{nil}
%global _build_id_links none

%install
mkdir -p "%{buildroot}/usr"
cp -a "%{payload}/usr/." "%{buildroot}/usr/"

%files
%{_bindir}/termior
%{_datadir}/applications/app.termior.Termior.desktop
%{_datadir}/icons/hicolor/*/apps/app.termior.Termior.*
%{_datadir}/doc/termior
