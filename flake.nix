{
  description = "Rustman, a native API testing desktop app";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      # nixpkgs no longer builds for Intel Macs.
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      # A shell with the pinned Rust toolchain (rust-toolchain.toml) and the
      # libraries iced and winit link or load at run time.
      devShells = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          # Same list as the "Install system dependencies" step in
          # .github/workflows/ci-iced.yml, plus what the finished binary
          # dlopens when a window opens.
          linuxLibs = with pkgs; [
            libxkbcommon
            wayland
            dbus
            libGL
            xorg.libX11
            xorg.libXcursor
            xorg.libXi
            xorg.libXrandr
          ];
          buildTools = with pkgs; [
            rustup
            pkg-config
            cmake
            gcc
            git
          ];
        in
        {
          default = pkgs.mkShell {
            packages = buildTools ++ pkgs.lib.optionals pkgs.stdenv.isLinux (linuxLibs ++ [
              pkgs.fontconfig
              pkgs.freetype
            ]);

            # Linking finds the libraries through the compiler wrapper; the
            # built binary finds the ones it loads at run time through this.
            LD_LIBRARY_PATH = pkgs.lib.optionalString pkgs.stdenv.isLinux (
              pkgs.lib.makeLibraryPath linuxLibs
            );
          };
        });
    };
}
