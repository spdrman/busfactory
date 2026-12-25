# PLACEHOLDER CHECKSUMS: the sha256 lines below are all zeros. The release workflow replaces
# this file with one rendered from the real SHA256SUMS (packaging/homebrew/render-formula.sh).
class Busfactory < Formula
  desc "Terminal client that drives several LLM providers and drivers"
  homepage "https://github.com/spdrman/busfactory"
  version "0.2.1"
  license "MIT"

  livecheck do
    url :stable
    strategy :github_latest
  end

  on_macos do
    on_arm do
      url "https://github.com/spdrman/busfactory/releases/download/v#{version}/busfactory-aarch64-apple-darwin.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/spdrman/busfactory/releases/download/v#{version}/busfactory-x86_64-apple-darwin.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/spdrman/busfactory/releases/download/v#{version}/busfactory-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/spdrman/busfactory/releases/download/v#{version}/busfactory-x86_64-unknown-linux-musl.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    # Homebrew enters the archive's single top-level folder (busfactory-<target>/) before this runs.
    bin.install "busfactory"
    generate_completions_from_executable(bin/"busfactory", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/busfactory version")
  end
end
