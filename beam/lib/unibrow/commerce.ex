defmodule Unibrow.Commerce do
  @moduledoc """
  Authorize native commerce for a single desktop launch. The standard
  workspace never inherits approval to contact a merchant or wallet.
  """

  def acp_mode(:connected, mode) when mode in ["checkout", "payments"], do: mode
  def acp_mode(_, _), do: "off"
end
