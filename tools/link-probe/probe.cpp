// Reference Link peer for the Ableton Link interop test (scripts/link-interop.sh).
// Built against the official Ableton Link library (GPL-2.0-or-later).
//
// usage: probe <seconds> [<t>:<bpm> ...]
//   Joins the Link session at 100 BPM, sets the tempo to <bpm> at <t> seconds, and prints
//   every 20 ms:  ref <monotonic us> <bpm> <phase in a 4-beat bar> <peers>
//   The time is CLOCK_MONOTONIC (std::chrono::steady_clock on Linux), so another process
//   can compare its own beats at the same instant.
#include <ableton/Link.hpp>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <thread>
#include <utility>
#include <vector>

int main(int argc, char** argv)
{
  if (argc < 2)
  {
    fprintf(stderr, "usage: probe <seconds> [<t>:<bpm> ...]\n");
    return 2;
  }
  const double dur = atof(argv[1]);
  std::vector<std::pair<double, double>> plan;
  for (int i = 2; i < argc; ++i)
  {
    double t = 0, b = 0;
    if (sscanf(argv[i], "%lf:%lf", &t, &b) == 2)
      plan.emplace_back(t, b);
  }
  ableton::Link link(100.0);
  link.enable(true);
  const auto start = std::chrono::steady_clock::now();
  while (true)
  {
    const auto mono = std::chrono::steady_clock::now();
    const auto host = link.clock().micros();
    const double el = std::chrono::duration<double>(mono - start).count();
    if (el > dur)
      break;
    auto st = link.captureAppSessionState();
    while (!plan.empty() && plan.front().first <= el)
    {
      st.setTempo(plan.front().second, host);
      link.commitAppSessionState(st);
      plan.erase(plan.begin());
      st = link.captureAppSessionState();
    }
    const long long us =
      std::chrono::duration_cast<std::chrono::microseconds>(mono.time_since_epoch()).count();
    printf("ref %lld %.4f %.6f %zu\n", us, st.tempo(), st.phaseAtTime(host, 4.0), link.numPeers());
    fflush(stdout);
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
  }
  return 0;
}
