# typed: strict
# frozen_string_literal: true

# Official Homebrew Formula for ShellMind Vision (`shellmind-vision`)
# Verify release provenance with:
#   gh attestation verify <archive> --repo qira-dev/ShellMind-Vision
class ShellmindVision < Formula
  desc "Deterministic desktop vision, 124-language OCR, SVG geometry, and native accessibility MCP engine"
  homepage "https://github.com/qira-dev/ShellMind-Vision"
  version "3.0.1"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "57221d408fac0f0425c0ab8ce5814866aeefc5fd30b8359e83e8ab1f112c69f3"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "da24a7924096de286deb1b31d2956695d1b5595cbcfb3843b70d15562fec4edb"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "0369d6671e89895b00f118e1e0c0fbed57214590560c4d6907a0e56045cda5cf"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "2f32bf132599f5aa921f3da57fbf3522305e985d10e689a2ef97c093f6908530"
    end
  end

  def install
    bin.install "shellmind-vision"
    generate_completions_from_executable(bin/"shellmind-vision", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/shellmind-vision --version")
    assert_match "shellmind-vision", shell_output("#{bin}/shellmind-vision completions bash")
  end
end
