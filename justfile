set positional-arguments

target := "x86_64-pc-windows-msvc"
release := "target" / target / "release"

_default:
    @just --list --unsorted

# The DLL on its own: the app embeds it, so it has to be there first
_dll:
    cargo xwin build --release -p deskgrid-tap --target {{target}}

# Cross-build everything for Windows
build: _dll
    cargo xwin build --release --workspace --exclude deskgrid-tap --target {{target}}

# Unit tests, run natively on Linux
test *args:
    cargo test -p deskgrid-core -p deskgrid-ipc -p deskgrid-minimap -p deskgrid-overview -p deskgrid-tracker -p deskgrid-ui "$@"

# The minimap as PNG files, at various heights and scales
pictures folder="target/pictures":
    cargo run -q -p deskgrid-minimap --example pictures -- {{folder}}

# The overview of made-up desktops as PNG files
overview-pictures folder="target/overview-pictures":
    cargo run -q -p deskgrid-overview --example overview-pictures -- {{folder}}

# Clippy: the platform-independent crates natively, everything for Windows
check:
    cargo clippy -p deskgrid-core -p deskgrid-ipc -p deskgrid-minimap -p deskgrid-overview -p deskgrid-tracker -p deskgrid-ui --all-targets -- -D warnings
    cargo xwin clippy --workspace --all-targets --target {{target}} -- -D warnings

# Start the VM if it isn't running, so that it survives the session that starts it
vm-start:
    scripts/vm-start

# Build, install into the VM, start deskgrid elevated
deploy: build
    scripts/deploy {{release}}

# Run an exe elevated on the VM desktop, print its output, exit with its exit code
run-elevated exe *args:
    scripts/run-elevated "$@"

# Build an example (crates/<crate>/examples/<name>.rs) and run it elevated on the VM desktop
example crate name *args: _dll
    cargo xwin build --release -p {{crate}} --example {{name}} --target {{target}}
    shift 2 && scripts/run-elevated {{release}}/examples/{{name}}.exe "$@"

# Start the deployed deskgrid again without copying anything
start:
    scripts/guest-ps1 start

# Quit deskgrid in the VM
stop:
    scripts/guest-ps1 stop

# Restart Explorer in the VM while deskgrid keeps running, which has to re-attach
restart-explorer:
    scripts/guest-ps1 restart-explorer

# Last lines of deskgrid's log in the VM
logs lines="50":
    @scripts/vm run 'Get-Content -Encoding UTF8 -Tail {{lines}} $env:LOCALAPPDATA\deskgrid\deskgrid.log'
