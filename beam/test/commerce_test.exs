defmodule Unibrow.CommerceTest do
  use ExUnit.Case, async: true

  test "only a connected launch may opt into ACP and token payments require a separate mode" do
    for mode <- ["checkout", "payments"] do
      assert Unibrow.Commerce.acp_mode(:standard, mode) == "off"
      assert Unibrow.Commerce.acp_mode(:connected, mode) == mode
    end

    for value <- [nil, "1", "true", "PAYMENTS", ""] do
      assert Unibrow.Commerce.acp_mode(:connected, value) == "off"
    end
  end
end
