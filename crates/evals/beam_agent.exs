# Driven by crates/evals/beam_agent.py on a disposable display.
alias Unibrow.Desktop
root = Path.join(System.fetch_env!("XDG_DATA_HOME"), "agent-unibrow-beam")
exe = Path.expand("../target/debug/agent-unibrow")
{:ok, pid} = Desktop.start_link({root, exe, System.argv()})
ref = Process.monitor(pid)

wait_for = fn predicate ->
  Enum.find_value(1..300, fn _ ->
    Process.sleep(100)
    state = Desktop.state(pid)
    if predicate.(state.agent), do: state
  end) || raise "Agent status timed out"
end

for action <- ~w(deny approve stop takeover) do
  state = wait_for.(&(&1["approvals"] > 0))
  %{"occupied" => true, "connected" => false, "backend" => "claude_code"} = state.agent
  [_, other] = state.row["keys"]
  {:error, :declined} = Desktop.command(pid, {:focus, other})
  File.touch!(Path.join(root, action <> ".pending"))

  if action == "takeover" do
    wait_for.(&(&1["approvals"] == 0))
    Process.sleep(400)
    %{"occupied" => true, "approvals" => 0} = Desktop.state(pid).agent
    {:error, :declined} = Desktop.command(pid, {:focus, other})
  else
    wait_for.(&(&1["occupied"] == false))
  end

  File.touch!(Path.join(root, action <> ".done"))
end

receive do
  {:DOWN, ^ref, :process, ^pid, :normal} -> :ok
end
