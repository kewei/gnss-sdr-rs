
#!/usr/bin/env python3
"""Plot Welch PSD from real or complex binary recordings."""

import argparse
from pathlib import Path

import matplotlib.pyplot as plt
import numpy as np
from scipy.signal import welch


def load_samples(path: Path, fmt: str) -> np.ndarray:
    """Load binary samples in the selected format."""

    is_int8 = fmt.endswith("int8")
    is_complex = fmt.startswith("complex")

    dtype = np.int8 if is_int8 else np.float32
    raw = np.fromfile(path, dtype=dtype)

    if is_complex:
        if raw.size % 2 != 0:
            raise ValueError("Complex input must contain an even number of values.")

        # Interleaved I/Q
        samples = raw[0::2].astype(np.float32) + (
            1j * raw[1::2].astype(np.float32)
        )
    else:
        samples = raw.astype(np.float32)

    # Normalize signed int8 to approximately [-1, 1)
    if is_int8:
        samples /= 128.0

    return samples


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)

    parser.add_argument("capture", type=Path)

    parser.add_argument(
        "--format",
        choices=[
            "real-int8",
            "real-f32",
            "complex-int8",
            "complex-f32",
        ],
        required=True,
        help="Input binary format",
    )

    parser.add_argument(
        "--sample-rate",
        type=float,
        required=True,
        help="Sampling frequency in Hz",
    )

    parser.add_argument(
        "--fft-size",
        type=int,
        default=65536,
        help="Welch segment length (default: 65536)",
    )

    parser.add_argument(
        "--overlap",
        type=float,
        default=0.5,
        help="Segment overlap ratio (default: 0.5)",
    )

    parser.add_argument(
        "--window",
        default="hann",
        help="Window function (default: hann)",
    )

    parser.add_argument("--save", type=Path)

    args = parser.parse_args()

    if args.sample_rate <= 0:
        parser.error("Sample rate must be positive.")

    if args.fft_size <= 0:
        parser.error("FFT size must be positive.")

    if not 0 <= args.overlap < 1:
        parser.error("Overlap must be in [0, 1).")

    samples = load_samples(args.capture, args.format)

    fft_size = args.fft_size
    noverlap = int(fft_size * args.overlap)

    if samples.size < fft_size:
        parser.error(
            f"Only {samples.size} samples available, "
            f"but FFT size is {fft_size}."
        )

    is_complex = args.format.startswith("complex")

    # Welch PSD estimation
    frequency_hz, power_spectrum = welch(
        samples,
        fs=args.sample_rate,
        window=args.window,
        nperseg=fft_size,
        noverlap=noverlap,
        detrend="constant",
        return_onesided=not is_complex,
        scaling="density",
    )

    # Center complex spectrum around zero frequency
    if is_complex:
        frequency_hz = np.fft.fftshift(frequency_hz)
        power_spectrum = np.fft.fftshift(power_spectrum)

    power_db = 10 * np.log10(
        np.maximum(power_spectrum, np.finfo(float).tiny)
    )

    duration = samples.size / args.sample_rate

    print(f"Format: {args.format}")
    print(f"Samples: {samples.size:,}")
    print(f"Duration: {duration:.3f} s")
    print(f"Sample rate: {args.sample_rate / 1e6:.6f} MHz")
    print(f"FFT size: {fft_size}")
    print(f"Frequency resolution: {args.sample_rate / fft_size:.2f} Hz")

    plt.figure(figsize=(12, 6))

    plt.plot(frequency_hz / 1e6, power_db)

    plt.xlabel("Frequency (MHz)")
    plt.ylabel("Power spectral density (dBFS/Hz)")
    plt.title(f"Spectrum: {args.capture.name}")

    plt.grid(True, alpha=0.3)
    plt.tight_layout()

    if args.save:
        plt.savefig(args.save, dpi=150)
        print(f"Saved plot to {args.save}")
    else:
        plt.show()

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
