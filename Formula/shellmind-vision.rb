# typed: strict
# frozen_string_literal: true

# Official Homebrew Formula for ShellMind Vision (`shellmind-vision`)
# Verify release provenance with:
#   gh attestation verify <archive> --repo qira-dev/ShellMind-Vision
class ShellmindVision < Formula
  desc "Zero-hallucination desktop perception, temporal video/stream analysis, calibrated OCR, and native accessibility MCP engine"
  homepage "https://github.com/qira-dev/ShellMind-Vision"
  version "4.0.0"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "4b6adcf2769a0f96c269250aa4b4230f7a11d9bd6f7e93c81d24228350959d58"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "4310063714f2256d244e910dadddd2ec67dcbef98ca4fe46b41f426420dc941b"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "1ab675770c0a782da6b76a631c6787b4da85af02bcc0f2830ff21ffe6e927e03"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "7948a7a3459c8fa376157e0ebc74ddf218f0cca0c6c717c192e9974a8f050f99"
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
