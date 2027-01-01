# Homebrew formula for Rustman. It lives in a tap (brew tap rust-man-org/tap
# && brew install rustman), since homebrew-core only takes projects that are
# notable on their own.
#
# After a release: set `version` to the tag (without the leading "v") and
# update the three sha256 lines from the release's SHA256SUMS.
class Rustman < Formula
  desc "Native API testing desktop app for HTTP and WebSocket"
  homepage "https://github.com/rust-man-org/rustman"
  version "0.4.1-dev.54"
  license "MIT"

  on_macos do
    url "https://github.com/rust-man-org/rustman/releases/download/v#{version}/Rustman-macos-universal.tar.gz"
    sha256 "ed2976d960217bac0f252d11e6f183864ca35f93fe2fd33ddb147af8ad333380"
  end

  on_linux do
    if Hardware::CPU.intel?
      url "https://github.com/rust-man-org/rustman/releases/download/v#{version}/rustman-linux-x86_64.tar.gz"
      sha256 "84b7a13dd05cdd5a6307d3c8dd3034ceb4dcceb858569db59ef50398e91b8818"
    else
      url "https://github.com/rust-man-org/rustman/releases/download/v#{version}/rustman-linux-aarch64.tar.gz"
      sha256 "5b3bc2b676e35191f17cb25115c703eeb9269af9c6f66eac790d34247b0f93b6"
    end
  end

  # The binary loads libxkbcommon and the Wayland client library at run
  # time, so they are not listed in its ELF headers.
  on_linux do
    depends_on "libxkbcommon"
    depends_on "wayland"
    depends_on "zlib"
  end

  def install
    # The macOS archive holds the binary at its root; the Linux one keeps it
    # next to the icon and desktop entry in a `rustman/` folder.
    bin.install(OS.mac? ? "rustman" : "rustman/rustman")
  end

  test do
    assert_predicate bin/"rustman", :executable?
  end
end
