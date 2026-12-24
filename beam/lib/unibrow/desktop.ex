defmodule Unibrow.Desktop do
  @moduledoc """
  Owns the desktop Port, logical tab identities and the SQLite checkpoint.
  The native window handles gestures immediately. Each write names the last
  revision observed here, so intervening native actions cancel stale work.
  """
  use GenServer
  alias Unibrow.Workspace
  alias Unibrow.Desktop.Store

  def start_link({root, exe}), do: start_link({root, exe, []})
  def start_link({root, exe, urls}), do: start_link({root, exe, urls, :standard})

  def start_link({_, _, _, mode} = opts) when mode in [:standard, :connected],
    do: GenServer.start_link(__MODULE__, opts)

  def state(pid), do: GenServer.call(pid, :state, 15_000)
  def command(pid, op), do: GenServer.call(pid, {:command, op}, 30_000)
  def stop(pid), do: GenServer.call(pid, :stop, 15_000)

  @impl true
  def init({root, executable, urls, mode}) do
    # flock holds the profile while the shell owns its CEF data directory.
    {:ok, tabs} = Workspace.start_link(:desktop)

    port =
      Port.open({:spawn_executable, System.find_executable("flock")}, [
        :binary,
        :exit_status,
        {:packet, 4},
        {:args, ["--nonblock", "--no-fork", Path.join(root, "desktop.lock"), executable]},
        {:env, environment(root, mode)}
      ])

    state = %{
      port: port,
      root: root,
      tabs: tabs,
      epoch: make_ref(),
      revision: 0,
      native: %{},
      docs: [],
      status: [],
      mode: mode,
      agent: nil,
      row: nil,
      checkpoint: nil,
      synced: %{},
      poll: nil,
      closing: false,
      limit: false
    }

    {:ok, state, {:continue, {:start, urls}}}
  end

  defp environment(root, mode) do
    # Keep user preferences separate from test hooks, app identity and permissions.
    prefs = ~w(UNIBROW_SPELLCHECK UNIBROW_DISCARD_AFTER_SECS)
    allowed = if mode == :connected, do: ["UNIBROW_UCP_PROFILE" | prefs], else: prefs

    unset =
      for {"UNIBROW_" <> _ = k, _} <- System.get_env(),
          k not in allowed,
          do: {String.to_charlist(k), false}

    unset ++
      [
        {~c"UNIBROW_DATA_DIR", String.to_charlist(root)},
        {~c"UNIBROW_APP_ID", ~c"agent-unibrow-beam"},
        {~c"UNIBROW_EXPERIMENT_PROFILE", ~c"1"},
        {~c"UNIBROW_BEAM_DESKTOP", ~c"1"},
        {~c"UNIBROW_BEAM_CONNECTED", if(mode == :connected, do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_BEAM_ACP",
         String.to_charlist(Unibrow.Commerce.acp_mode(mode, System.get_env("UNIBROW_ACP_MODE")))},
        {~c"UNIBROW_START_URL", ~c"unibrow://home/"}
      ]
  end

  @impl true
  def handle_continue({:start, urls}, state) do
    # Do not write the bootstrap tab over an existing checkpoint.
    {revision, initial} = ready(state)
    state = %{state | revision: revision}

    saved = Store.load(state.root)

    state =
      case Store.plan(saved, urls) do
        nil ->
          reconcile(state, initial)

        %{"session" => session, "keys" => keys} ->
          "accepted" = request(state, %{restore: %{session: session}})
          {rev, restored} = ready(state)
          if length(restored["ids"]) != length(keys), do: raise("Incomplete desktop restore")
          bindings = Map.new(Enum.zip(restored["ids"], keys))
          reconcile(%{state | revision: rev, row: saved}, restored, bindings)
      end

    IO.puts("Elixir workspace ready · #{state.mode} · #{map_size(state.native)} tab(s)")
    schedule()
    {:noreply, state}
  end

  defp ready(state, tries \\ 150)
  defp ready(_, 0), do: raise("Desktop did not become ready")

  defp ready(state, tries) do
    case request(state, "read") do
      %{"snapshot" => snapshot, "revision" => revision} ->
        agent_status!(snapshot["agent"], state.mode)
        {revision, snapshot}

      "waiting" ->
        Process.sleep(80)
        ready(state, tries - 1)

      _ ->
        raise "Unexpected desktop startup state"
    end
  end

  defp schedule, do: Process.send_after(self(), :sync, 200)

  @impl true
  def handle_info(:sync, %{closing: true} = state), do: {:noreply, state}

  # Background reads are asynchronous. A suspended shell can resume after
  # any delay without accumulating polls or timing out the workspace.
  def handle_info(:sync, %{poll: nil} = state) do
    {:noreply, %{state | poll: send_request(state, "read")}}
  end

  def handle_info(:sync, state), do: {:noreply, state}

  def handle_info(:checkpoint, state) do
    {:noreply, flush_checkpoint(state)}
  end

  def handle_info({port, {:data, bytes}}, %{port: port, poll: id} = state) do
    {:noreply, finish_poll(state, decode_reply(bytes, id))}
  catch
    {:final, snapshot} -> finish(state, snapshot)
  end

  def handle_info({port, {:exit_status, status}}, %{port: port} = state) do
    {:stop, if(status == 0, do: :normal, else: {:shell_exit, status}), flush_checkpoint(state)}
  end

  defp finish(state, snapshot) do
    next = reconcile(state, snapshot) |> flush_checkpoint()

    receive do
      {port, {:exit_status, 0}} when port == state.port -> {:stop, :normal, next}
      {port, {:exit_status, code}} when port == state.port -> {:stop, {:shell_exit, code}, next}
    after
      10_000 -> {:stop, :shell_exit_timeout, next}
    end
  end

  @impl true
  def handle_call(action, from, state) do
    # Drain the one outstanding read before issuing a command. A mutation
    # must use the revision that includes all preceding native gestures.
    state =
      if state.poll,
        do: finish_poll(state, await_reply(state.port, state.poll, :pending_poll)),
        else: state

    case action do
      :stop ->
        "stopping" = request(state, "stop")
        {:reply, :ok, %{state | closing: true}}

      :state ->
        next = sync(state)
        {:reply, Map.take(next, [:row, :native, :docs, :status, :agent, :revision, :limit]), next}

      {:command, op} ->
        with false <- state.limit,
             false <- state.agent["occupied"],
             {:ok, command} <- translate(op, state.native),
             "accepted" <- request(state, command) do
          {:reply, :ok, sync(state)}
        else
          "stale" -> {:reply, {:error, :stale}, sync(state)}
          _ -> {:reply, {:error, :declined}, state}
        end
    end
  catch
    :pending_poll ->
      # No command was sent. Leave the poll in flight for handle_info,
      # so a suspended desktop can't apply this command after caller timeout.
      {:reply, {:error, :busy}, state}

    {:final, snapshot} ->
      GenServer.reply(from, {:error, :closed})
      finish(state, snapshot)
  end

  defp finish_poll(state, reply) do
    next = sync_reply(%{state | poll: nil}, reply)
    schedule()
    next
  end

  defp sync(state), do: sync_reply(state, request(state, "read"))

  defp sync_reply(state, reply) do
    case reply do
      %{"revision" => rev, "snapshot" => snapshot} when rev > state.revision ->
        reconcile(%{state | revision: rev, limit: false}, snapshot)

      "limit" ->
        unless state.limit, do: IO.warn("Session save paused above 100 tabs")
        %{state | limit: true, revision: 0}

      "waiting" ->
        state

      "unchanged" ->
        # Rebind workers that restarted without a document.
        bind_documents(state)

      _ ->
        raise "Invalid workspace revision"
    end
  end

  # Reject old shells and contradictory approval state before a restore or mutation.
  @doc false
  def agent_status!(
        %{
          "chat" => chat,
          "backend" => backend,
          "occupied" => busy,
          "approvals" => count,
          "background" => background,
          "connected" => connected
        } = agent,
        mode
      )
      when map_size(agent) == 6 and is_integer(chat) and
             backend in ~w(claude_code codex open_code anthropic_api) and is_boolean(busy) and
             is_integer(count) and count >= 0 and (count == 0 or busy) and
             is_integer(background) and background >= 0 and connected == (mode == :connected),
      do: agent

  def agent_status!(_, _),
    do: raise("Incompatible desktop agent status. Rebuild the debug shell.")

  defp reconcile(state, snapshot, restored \\ %{}) do
    %{"session" => session, "ids" => ids, "docs" => docs} = snapshot
    agent = agent_status!(snapshot["agent"], state.mode)

    unless is_list(ids) and ids == Enum.uniq(ids) and Enum.all?(ids, &(is_integer(&1) and &1 > 0)) and
             length(ids) == length(docs) and Enum.all?(docs, &(is_integer(&1) and &1 >= 0)),
           do: raise("Invalid native bindings")

    native =
      Map.new(ids, fn id ->
        key =
          state.native[id] || restored[id] ||
            Store.key()

        {id, key}
      end)

    keys = Enum.map(ids, &Map.fetch!(native, &1))
    # URI.new can be stricter than Chromium. Never take down the live
    # workspace because a single address cannot round-trip.
    session =
      update_in(session["urls"], fn urls ->
        Enum.map(urls, fn url -> if Store.address?(url), do: url, else: "unibrow://home/" end)
      end)

    row = %{"session" => session, "keys" => keys}
    unless Store.valid?(row), do: raise("Invalid workspace snapshot")

    for {id, key} <- state.native,
        !Map.has_key?(native, id),
        do: :ok = Workspace.close(state.tabs, key)

    for {id, key} <- native,
        !Map.has_key?(state.native, id),
        do: {:ok, _} = Workspace.bind(state.tabs, state.epoch, key, id)

    next = %{
      state
      | native: native,
        docs: docs,
        status: snapshot["status"],
        agent: agent,
        row: row
    }

    next = bind_documents(next)
    if row != state.row, do: schedule_checkpoint(next), else: next
  end

  # One bounded write per burst, always of the latest row. Don't reset the
  # timer on every switch, or continuous navigation could starve recovery.
  defp schedule_checkpoint(%{checkpoint: nil} = state) do
    %{state | checkpoint: Process.send_after(self(), :checkpoint, 250)}
  end

  defp schedule_checkpoint(state), do: state

  defp flush_checkpoint(%{checkpoint: nil} = state), do: state

  defp flush_checkpoint(state) do
    :ok = Store.save(state.root, state.row)
    %{state | checkpoint: nil}
  end

  defp bind_documents(state) do
    workers =
      Map.new(Supervisor.which_children(state.tabs), fn {key, pid, _, _} -> {key, pid} end)

    by_key = Map.new(state.native, fn {id, key} -> {key, id} end)

    # Avoid a synchronous round trip to every tab on every poll. A changed
    # pid invalidates the cached binding even when the document is unchanged.
    synced =
      for {key, doc} <- Enum.zip(state.row["keys"], state.docs),
          doc > 0,
          pid = workers[key],
          is_pid(pid),
          reduce: %{} do
        acc ->
          id = Map.fetch!(by_key, key)
          binding = {pid, id, doc}

          if state.synced[key] == binding do
            Map.put(acc, key, binding)
          else
            case Workspace.sync(pid, state.epoch, id, doc) do
              :ok -> Map.put(acc, key, binding)
              {:error, :disconnected} -> acc
              _ -> raise "Document revision regressed"
            end
          end
      end

    %{state | synced: synced}
  end

  @doc false
  def translate(op, native) do
    by_key = Map.new(native, fn {id, key} -> {key, id} end)

    case op do
      {:open, url} ->
        if Store.address?(url), do: {:ok, %{open: %{url: url}}}, else: :invalid

      {:navigate, key, url} when is_map_key(by_key, key) ->
        if Store.address?(url),
          do: {:ok, %{navigate: %{id: by_key[key], url: url}}},
          else: :invalid

      {action, key} when action in [:focus, :close] and is_map_key(by_key, key) ->
        {:ok, %{action => %{id: by_key[key]}}}

      {:split, keys, layout} when is_list(keys) and length(keys) in [0, 2, 3, 4, 5] ->
        if Store.layout?(length(keys), layout) and keys == Enum.uniq(keys) and
             Enum.all?(keys, &Map.has_key?(by_key, &1)) do
          {:ok, %{split: %{ids: Enum.map(keys, &Map.fetch!(by_key, &1)), layout: layout}}}
        else
          :invalid
        end

      _ ->
        :invalid
    end
  end

  defp request(state, op), do: await_reply(state.port, send_request(state, op), :command)

  defp send_request(%{port: port, revision: rev}, op) do
    id = System.unique_integer([:positive, :monotonic])
    data = JSON.encode!(%{v: 2, id: id, revision: rev, op: op})
    if byte_size(data) > 1_048_576, do: raise("Workspace request too large")
    true = Port.command(port, data)
    id
  end

  defp decode_reply(bytes, id) when byte_size(bytes) <= 1_048_576 do
    case JSON.decode(bytes) do
      {:ok, %{"v" => 2, "id" => ^id, "result" => result}} when is_integer(id) ->
        result

      {:ok, %{"v" => 2, "id" => 0, "result" => %{"final" => snapshot}}} ->
        throw({:final, snapshot})

      _ ->
        raise "Unexpected desktop reply"
    end
  end

  defp await_reply(port, id, kind) do
    timeout = if kind == :pending_poll, do: 2_500, else: 12_000

    receive do
      {^port, {:data, bytes}} ->
        decode_reply(bytes, id)

      {^port, {:exit_status, 1}} ->
        raise "Shell failed or workspace already open"

      {^port, {:exit_status, status}} ->
        raise "Shell exited (#{status})"
    after
      timeout ->
        if kind == :pending_poll, do: throw(:pending_poll)
        raise "Desktop command timed out. No command was retried."
    end
  end

  @impl true
  def terminate(_, state) do
    if Port.info(state.port), do: Port.close(state.port)
    if Process.alive?(state.tabs), do: Supervisor.stop(state.tabs)
  end

  @impl true
  def format_status(status), do: Map.merge(status, %{state: :private, message: :private})
end
