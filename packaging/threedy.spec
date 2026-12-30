%global debug_package %{nil}
%undefine _annotated_build
%global _buildhost reproducible
%global source_date_epoch_from_changelog 0
%global use_source_date_epoch_as_buildtime 1
%global clamp_mtime_to_source_date_epoch 1

Name:           threedy
Version:        %{pkg_version}
Release:        %{pkg_release}%{?dist}
URL:            https://github.com/celso-alexandre/3dy
Summary:        3D printing slicer with a printer, colors and settings per plate

License:        AGPL-3.0-only AND %{dependency_licenses}
Source0:        threedy-%{version}.tar.gz
Source1:        threedy-%{version}-vendor.tar.gz
Source2:        io.github.celso_alexandre.threedy.desktop
Source3:        io.github.celso_alexandre.threedy.metainfo.xml
Source4:        THIRD-PARTY-NOTICES.txt
Source5:        io.github.celso_alexandre.threedy.links.desktop
Source6:        trellis-cli
Source7:        GENERATOR-NOTICES.txt

ExclusiveArch:  x86_64
Provides:       3dy = %{version}-%{release}

%if 0%{!?rust_folder:1}
BuildRequires:  cargo
BuildRequires:  rust
%endif
BuildRequires:  gcc
BuildRequires:  libxkbcommon-devel
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib

Requires:       flatpak
Requires:       util-linux-core
Requires:       bubblewrap
Requires:       gtk3%{?_isa}
Requires:       python3-gobject-base
Requires:       webkit2gtk4.1%{?_isa}
Requires:       xdg-user-dirs
Requires:       systemd
Requires:       vulkan-loader%{?_isa}
Requires:       libwayland-client%{?_isa}
Requires:       libxkbcommon%{?_isa}
Requires:       hicolor-icon-theme
Requires:       (kdialog or zenity)
Recommends:     mesa-vulkan-drivers%{?_isa}
Recommends:     libX11%{?_isa}
Recommends:     libX11-xcb%{?_isa}
Recommends:     libXcursor%{?_isa}
Recommends:     libXi%{?_isa}
Recommends:     libxkbcommon-x11%{?_isa}
Recommends:     glib2

%description
3dy opens normal 3mf files with many plates, each with its own printer, colors
and settings, and slices each plate with that printer's official engine, which
it starts from the installed Bambu Studio and Anycubic Slicer Next flatpaks.
"3dy mcp" connects Claude to the open window.

%prep
%setup -q
%setup -q -T -D -a 1
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "vendor"
EOF

%build
%{?rust_folder:export PATH=%{rust_folder}/bin:$PATH}
export CARGO_HOME=$PWD/.cargo-home CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols
export RUSTFLAGS="--remap-path-prefix=$PWD=/threedy -Clink-arg=-Wl,-z,relro,-z,now -Clink-arg=-Wl,--build-id=sha1"
export CFLAGS="$CFLAGS -ffile-prefix-map=$PWD=/threedy"
cargo build --release --locked --offline -p slicer-app -p slicer-printers --bin slicer-app --bin 3dy-printer %{?app_features:--features slicer-app/%{app_features}}

%install
install -D -m 0755 target/release/slicer-app %{buildroot}%{_bindir}/3dy
install -D -m 0755 target/release/3dy-printer %{buildroot}%{_bindir}/3dy-printer
install -D -m 0755 %{SOURCE6} %{buildroot}%{_libexecdir}/3dy/trellis-cli
install -D -m 0644 assets/icon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.celso_alexandre.threedy.svg
install -D -m 0644 crates/app/assets/icon-128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/io.github.celso_alexandre.threedy.png
install -D -m 0644 %{SOURCE3} %{buildroot}%{_metainfodir}/io.github.celso_alexandre.threedy.metainfo.xml
desktop-file-install --dir=%{buildroot}%{_datadir}/applications %{SOURCE2} %{SOURCE5}
cp -p %{SOURCE4} %{SOURCE7} .

%check
%{?rust_folder:export PATH=%{rust_folder}/bin:$PATH}
desktop-file-validate %{buildroot}%{_datadir}/applications/*.desktop
appstream-util validate-relax --nonet %{buildroot}%{_metainfodir}/io.github.celso_alexandre.threedy.metainfo.xml
tools=$(dirname "$(command -v cargo)")
if [ "$tools" = /usr/bin ]; then tools=$PWD; fi
if grep -aq -e "$PWD" -e '/registry/src/' -e "$tools" %{buildroot}%{_bindir}/3dy %{buildroot}%{_bindir}/3dy-printer; then echo "a build path is in the program" >&2; exit 1; fi
%{buildroot}%{_bindir}/3dy --version | grep -F '%{program_version}'
%if 0%{!?skip_tests:1}
export CARGO_HOME=$PWD/.cargo-home CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0
cargo test --release --locked --offline -p slicer-package -p slicer-model -p slicer-threemf -p slicer-project -p slicer-editor
%endif

%files
%license LICENSE THIRD-PARTY-NOTICES.txt GENERATOR-NOTICES.txt
%{_bindir}/3dy
%{_bindir}/3dy-printer
%{_libexecdir}/3dy
%{_datadir}/applications/io.github.celso_alexandre.threedy.desktop
%{_datadir}/applications/io.github.celso_alexandre.threedy.links.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.celso_alexandre.threedy.svg
%{_datadir}/icons/hicolor/128x128/apps/io.github.celso_alexandre.threedy.png
%{_metainfodir}/io.github.celso_alexandre.threedy.metainfo.xml

%changelog
* Wed Dec 30 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.4.0-1
- Model stores in tabs, a start page in one row, arrow and hand on the plate
- Ask before closing when hidden, one Anycubic Slicer at a time

* Mon Dec 28 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.3.0-1
- 24 languages: 3dy follows the system, and the globe at the top changes it
- 15 printers of Anycubic and Bambu Lab, with nozzles from 0.2 to 0.8 mm; the first start asks which ones the person has
- Printers with the ACE count the plastic they purge, and filaments follow the nozzle material
- A history of what was printed, with grams and cost, that Claude can read
- Messages stay where they help, say why, and offer the next step

* Sat Dec 26 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.10-1
- Taking units off a full plate gives the others wider gaps, two seconds after the last change
- A switch in the file menu turns this off, and "Organizar peças" in the plate menu does it at any time
- Pieces placed by hand stay where they are, and one undo takes back the gaps together with the last change

* Sat Dec 26 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.9-1
- After a model is made from a photo, doubtful spots are listed: thin places, specks and a base that may not hold
- One click looks at the spot from close by, one click fixes it, and it is measured again
- Claude gets the same list and can show a spot, fix it or accept it
- No more rough ridge where two shapes meet

* Sat Dec 26 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.8-1
- A model made from a photo is solid: the generator only makes a thin shell
- Loose crumbs are taken off, the surface is smoothed and the base is flat
- A model that comes lying down is put on its feet
- A neck or joint that would break is told as soon as the model is ready
- Less detail is tried when the finest does not work
- A white figure in front of a white wall gets the colors of its photo

* Sat Dec 26 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.7-1
- A model made from a photo gets the colors of the photo, and keeps its black eyes
- 3dy brings its own generator, so the shape is seen forming on every computer
- Model files another program already downloaded are used where they are

* Sat Dec 26 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.6-1
- A photo opened, dropped or pasted becomes a 3D model in a project of its own
- The start screen says which quality this computer can make
- Text and pictures copied in other programs can be pasted

* Fri Dec 25 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.5-1
- A model made from a picture is seen on the plate while it forms

* Fri Dec 25 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.4-1
- Slicing without a printer asks for one beside the button

* Fri Dec 25 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.3-1
- Open models of up to 1.5 GB unpacked, and tell a large file from a damaged one

* Fri Dec 25 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.2-1
- Slice also where one home folder has two names

* Fri Dec 25 2026 Celso Alexandre <celso-alexandre@users.noreply.github.com> - 0.2.1-1
- First version installed, on trial

