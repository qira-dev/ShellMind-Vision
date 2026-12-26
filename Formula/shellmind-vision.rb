# typed: strict
# frozen_string_literal: true

# Official Homebrew Formula for ShellMind Vision (`shellmind-vision`)
# Verify release provenance with:
#   gh attestation verify <archive> --repo qira-dev/ShellMind-Vision
class ShellmindVision < Formula
  desc "Zero-hallucination desktop perception, temporal video/stream analysis, calibrated OCR, and native accessibility MCP engine"
  homepage "https://github.com/qira-dev/ShellMind-Vision"
  version "5.0.0"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "597de589ae2ec916347e05903a975ae38619b169d6484ff5346582dde8101965"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "b41e913764bd4df5ee1ee79743860b54c85e8f1416cc1a771cb03de405d65cef"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "2b3afe8802a85587f6c5b09523300b1e8d405db34d0d4cf1ab84a066071befab"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "7058241787508615bd33430272657ccf7e3f027d0fa7923f6d28137dd291b6d3"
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
